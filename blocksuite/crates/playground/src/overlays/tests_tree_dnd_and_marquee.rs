//! Deterministic headless integration tests for multi-level tree drag-and-drop,
//! drag-handle `+` quick-insert, Page-margin marquee selection, frame-rate-only edge auto-scroll,
//! drop-indicator motion, and numbered-list renumbering.

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, time::Duration};

    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, DatabaseSpec, DatabaseViewSpec, ListType, ParagraphType},
        session::PageDocSession,
    };
    use ui::{
        AppContext, EntityInputHandler, FrameSnapshot, HeadlessPlatform, KeyDownEvent, Keystroke,
        Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
        audit_frame_snapshot, point, px,
    };
    use y_octo::{Any, SessionValue};

    use crate::{
        DocState, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
        TOPBAR_HEIGHT,
        editor_session::{DocPoint, DocumentSelection},
    };

    use crate::overlays::{
        DROP_INDICATOR_THICKNESS, EDGE_AUTO_SCROLL_MAX_DELTA_PX, OverlayEvent, block_text,
        can_accept_nested_child, can_hold_children, edge_auto_scroll_delta,
        is_valid_reparent_target,
    };

    struct Harness {
        platform: std::rc::Rc<HeadlessPlatform>,
        app: ui::ApplicationHandle,
        win: ui::WindowHandle<PlaygroundView>,
        hw: ui::HeadlessWindow,
    }

    impl Harness {
        fn open(build: impl FnOnce(&mut PageDocSession)) -> Self {
            let mut state = DocState::new("tree-dnd-doc", 42).unwrap();
            state
                .workspace
                .create_page(HOME_PAGE_ID, "Tree DnD", 1)
                .unwrap();
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            let page_spec = BlockSpec::Page {
                title: "Tree DnD".into(),
            };
            let note_spec = BlockSpec::Note { xywh: None };
            page.add_block("page", page_spec, None, None, 1).unwrap();
            page.add_block("note", note_spec, Some("page"), None, 2)
                .unwrap();
            build(page);
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let win = app.update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    let mut opts = PlaygroundOptions::default();
                    opts.mode = PlaygroundMode::Page;
                    opts.theme = PlaygroundTheme::Light;
                    cx.new(|cx| {
                        let mut v = PlaygroundView::with_options(opts, cx);
                        v.set_document(state, cx);
                        v
                    })
                })
                .unwrap()
            });
            let hw = platform.windows().into_iter().next().unwrap();
            hw.request_frame();
            platform.run_until_parked();
            Self {
                platform,
                app,
                win,
                hw,
            }
        }

        fn read<R>(&self, f: impl FnOnce(&PlaygroundView) -> R) -> R {
            self.app
                .update(|cx| self.win.read_with(cx, |v, _| f(v)))
                .unwrap()
        }

        fn update<R>(
            &self,
            f: impl FnOnce(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>) -> R,
        ) -> R {
            self.app.update(|cx| self.win.update(cx, f)).unwrap()
        }

        fn frame(&self) -> FrameSnapshot {
            self.hw.request_frame();
            self.platform.run_until_parked();
            self.update(|_, w, _| w.frame_snapshot().clone())
        }

        fn settle(&self, ms: u64) -> FrameSnapshot {
            self.platform.advance_clock(Duration::from_millis(ms));
            self.frame()
        }

        fn overlay(&self, ev: OverlayEvent) {
            self.update(|v, w, cx| v.dispatch_overlay(ev, w, cx));
        }

        fn mouse_down(&self, x: f32, y: f32) {
            let ev = MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(x), px(y)),
                modifiers: Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            };
            self.update(|v, w, cx| v.page_mouse_down(&ev, w, cx));
            self.frame();
        }

        fn move_mouse(&self, x: f32, y: f32, pressed: bool) {
            let ev = MouseMoveEvent {
                position: point(px(x), px(y)),
                pressed_button: pressed.then_some(MouseButton::Left),
                modifiers: Modifiers::none(),
            };
            self.update(|v, w, cx| v.root_mouse_move(&ev, w, cx));
        }

        fn mouse_up(&self, x: f32, y: f32) {
            let ev = MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(x), px(y)),
                modifiers: Modifiers::none(),
                click_count: 1,
            };
            self.update(|v, w, cx| v.root_mouse_up(&ev, w, cx));
            self.frame();
        }

        fn press_key(&self, key: &str, key_char: Option<&str>) {
            let ev = KeyDownEvent {
                keystroke: Keystroke {
                    modifiers: Modifiers::none(),
                    key: key.into(),
                    key_char: key_char.map(Into::into),
                },
                is_held: false,
                prefer_character_input: false,
            };
            self.update(|v, w, cx| v.overlay_key_down(&ev, w, cx));
            self.frame();
        }

        fn type_text(&self, text: &str) {
            self.update(|v, w, cx| v.replace_text_in_range(None, text, w, cx));
            self.frame();
        }

        fn undo(&self) {
            let ev = KeyDownEvent {
                keystroke: Keystroke {
                    modifiers: Modifiers {
                        platform: true,
                        control: true,
                        ..Modifiers::default()
                    },
                    key: "z".into(),
                    key_char: None,
                },
                is_held: false,
                prefer_character_input: false,
            };
            self.update(|v, w, cx| v.editor_key_down(&ev, w, cx));
            self.frame();
        }

        fn plain(&self, id: &str) -> String {
            self.read(|v| {
                block_text(v.page_snapshot().unwrap().block(id).unwrap())
                    .unwrap()
                    .plain
                    .clone()
            })
        }

        fn children(&self, parent_id: &str) -> Vec<String> {
            self.read(|v| {
                v.page_snapshot()
                    .unwrap()
                    .block(parent_id)
                    .unwrap()
                    .children
                    .iter()
                    .map(|c| c.id.clone())
                    .collect()
            })
        }

        fn block_rect(&self, id: &str) -> crate::block_flow::FlowRect {
            self.read(|v| v.flow_layout().unwrap().block(id).unwrap().rect())
        }

        fn content(&self, id: &str) -> BlockContent {
            self.read(|v| {
                v.page_snapshot()
                    .unwrap()
                    .block(id)
                    .unwrap()
                    .content
                    .clone()
            })
        }

        fn caret(&self) -> Option<(String, u64)> {
            self.read(|v| {
                v.editor
                    .selection
                    .as_ref()
                    .map(|s| (s.focus.block_id.clone(), s.focus.offset()))
            })
        }

        fn drag_to(&self, id: &str, x: f32, y: f32) {
            self.overlay(OverlayEvent::DragStart(id.into()));
            self.frame();
            self.move_mouse(x, y, true);
            self.frame();
            self.mouse_up(x, y);
        }
    }

    fn para(
        p: &mut PageDocSession,
        id: &str,
        parent: &str,
        kind: ParagraphType,
        text: &str,
        ts: u64,
    ) {
        let spec = BlockSpec::Paragraph {
            paragraph_type: kind,
            text: text.into(),
        };
        p.add_block(id, spec, Some(parent), None, ts).unwrap();
    }

    fn list(
        p: &mut PageDocSession,
        id: &str,
        parent: &str,
        kind: ListType,
        text: &str,
        order: Option<i32>,
        ts: u64,
    ) {
        let spec = BlockSpec::List {
            list_type: kind,
            text: text.into(),
            checked: false,
            order,
        };
        p.add_block(id, spec, Some(parent), None, ts).unwrap();
    }

    #[test]
    fn tree_dnd_collapsed_heading_migration_and_collapsed_list_drop() {
        let h = Harness::open(|p| {
            list(
                p,
                "list-1",
                "note",
                ListType::Bulleted,
                "Collapsed bullet",
                None,
                8,
            );
            para(
                p,
                "list-1-child",
                "list-1",
                ParagraphType::Text,
                "Hidden child",
                9,
            );
            for (i, (id, kind, txt)) in [
                ("h2-a", ParagraphType::H2, "Section A"),
                ("body-a1", ParagraphType::Text, "Hidden A1"),
                ("body-a2", ParagraphType::Text, "Hidden A2"),
                ("h2-b", ParagraphType::H2, "Section B"),
                ("body-b", ParagraphType::Text, "Visible B"),
            ]
            .into_iter()
            .enumerate()
            {
                para(p, id, "note", kind, txt, 10 + i as u64);
            }
            for (i, id) in ["h2-a", "list-1"].into_iter().enumerate() {
                p.set_block_prop(
                    id,
                    "prop:collapsed",
                    SessionValue::Any(Any::True),
                    17 + i as u64,
                )
                .unwrap();
            }
        });

        let snap = h.read(|v| v.page_snapshot().unwrap().clone());
        let root = snap.root.as_ref().unwrap();
        let bundled = h.read(|v| v.resolve_multi_drag_ids("h2-a"));
        assert_eq!(bundled, vec!["h2-a", "body-a1", "body-a2"]);
        assert!(!is_valid_reparent_target(root, &bundled, "list-1"));
        assert!(is_valid_reparent_target(root, &bundled, "note"));

        let body_b = h.block_rect("body-b");
        let col_x = crate::block_flow::page_geometry(1280.0).column_x;
        h.drag_to("h2-a", col_x + 10.0, TOPBAR_HEIGHT + body_b.bottom() + 2.0);
        assert_eq!(
            h.children("note"),
            vec!["list-1", "h2-b", "body-b", "h2-a", "body-a1", "body-a2"]
        );
        assert!(h.read(|v| v.flow_layout().unwrap().block("body-b").is_some()));

        // Dropping `body-b` into a CRDT-collapsed bulleted list expands `prop:collapsed` in one undo step.
        let list_rect = h.block_rect("list-1");
        h.drag_to(
            "body-b",
            col_x + 32.0,
            TOPBAR_HEIGHT + list_rect.bottom() + 2.0,
        );
        assert_eq!(h.children("list-1"), vec!["list-1-child", "body-b"]);
        assert!(matches!(
            h.content("list-1"),
            BlockContent::List {
                collapsed: false,
                ..
            }
        ));
        assert!(h.read(|v| v.flow_layout().unwrap().block("body-b").is_some()));
        h.undo();
        assert_eq!(h.children("list-1"), vec!["list-1-child"]);
        assert!(matches!(
            h.content("list-1"),
            BlockContent::List {
                collapsed: true,
                ..
            }
        ));

        // Dropping a paragraph right below a collapsed heading expands the heading in the same undo step
        // so the dropped block lands after the section and remains immediately visible.
        let h2_a_rect = h.block_rect("h2-a");
        h.drag_to(
            "body-b",
            col_x + 10.0,
            TOPBAR_HEIGHT + h2_a_rect.bottom() + 2.0,
        );
        assert_eq!(
            h.children("note"),
            vec!["list-1", "h2-b", "h2-a", "body-a1", "body-a2", "body-b"]
        );
        assert!(h.read(|v| v.flow_layout().unwrap().block("body-b").is_some()));
        h.undo();
        assert!(matches!(
            h.content("h2-a"),
            BlockContent::Paragraph {
                collapsed: true,
                ..
            }
        ));
    }

    #[test]
    fn tree_dnd_escape_cancel_drop_indicator_transition_and_schema_rules() {
        let h = Harness::open(|p| {
            list(
                p,
                "parent-list",
                "note",
                ListType::Bulleted,
                "Parent list",
                None,
                10,
            );
            para(
                p,
                "only-child",
                "parent-list",
                ParagraphType::Text,
                "Only child",
                11,
            );
            for (id, icon, ts) in [
                ("callout-1", "\u{1F4A1}", 12),
                ("callout-2", "\u{1F525}", 13),
            ] {
                p.add_block(
                    id,
                    BlockSpec::Callout {
                        icon: icon.into(),
                        background_color: None,
                    },
                    Some("note"),
                    None,
                    ts,
                )
                .unwrap();
            }
            p.add_block("div-1", BlockSpec::Divider, Some("note"), None, 14)
                .unwrap();
        });

        let snap = h.read(|v| v.page_snapshot().unwrap().clone());
        let root = snap.root.as_ref().unwrap();
        assert!(!can_accept_nested_child(snap.block("callout-1").unwrap()));
        assert!(can_hold_children(snap.block("callout-1").unwrap()));
        assert!(is_valid_reparent_target(
            root,
            &["only-child".into()],
            "callout-1"
        ));
        assert!(!is_valid_reparent_target(
            root,
            &["callout-2".into()],
            "callout-1"
        ));
        assert!(!is_valid_reparent_target(
            root,
            &["div-1".into()],
            "parent-list"
        ));

        let (child_rect, callout_rect) = (h.block_rect("only-child"), h.block_rect("callout-1"));
        let col_x = crate::block_flow::page_geometry(1280.0).column_x;
        h.overlay(OverlayEvent::DragStart("only-child".into()));
        h.frame();
        h.move_mouse(col_x + 32.0, TOPBAR_HEIGHT + child_rect.bottom(), true);
        assert!(!h.frame().elements.contains_key("overlay.drop_indicator"));

        // 100 ms drop-indicator transition interpolates mid-flight at 50 ms and settles at 100 ms.
        h.move_mouse(col_x + 8.0, TOPBAR_HEIGHT + child_rect.bottom() + 2.0, true);
        let ind1 = h.frame().elements["overlay.drop_indicator"].bounds;
        assert_eq!(ind1.height, DROP_INDICATOR_THICKNESS);
        assert_eq!(DROP_INDICATOR_THICKNESS, 3.0);

        h.move_mouse(
            col_x + 8.0,
            TOPBAR_HEIGHT + callout_rect.bottom() + 2.0,
            true,
        );
        h.frame();
        let y_mid = h.settle(50).elements["overlay.drop_indicator"].bounds.y;
        let y2 = h.settle(60).elements["overlay.drop_indicator"].bounds.y;
        assert!(y2 > ind1.y + 10.0 && y_mid > ind1.y + 1.0 && y_mid < y2 - 0.5);

        // Escape during active tree drag cancels cleanly with zero CRDT mutation.
        let rev_before = h.read(|v| v.page().unwrap().revision());
        h.press_key("escape", None);
        assert!(h.read(|v| v.overlays().dragged_block().is_none()));
        assert!(!h.frame().elements.contains_key("overlay.drop_indicator"));
        assert_eq!(h.read(|v| v.page().unwrap().revision()), rev_before);
        assert_eq!(h.children("parent-list"), vec!["only-child"]);

        h.drag_to(
            "only-child",
            col_x + 8.0,
            TOPBAR_HEIGHT + child_rect.bottom() + 2.0,
        );
        assert_eq!(&h.children("note")[..2], ["parent-list", "only-child"]);
    }

    #[test]
    fn tree_dnd_handle_bounds_add_button_collapsed_heading_and_autohide() {
        let h = Harness::open(|p| {
            para(p, "h2-with-body", "note", ParagraphType::H2, "Has body", 10);
            para(p, "p-body", "note", ParagraphType::Text, "Body text", 11);
            para(
                p,
                "p-nested",
                "p-body",
                ParagraphType::Text,
                "Nested child",
                12,
            );
            p.add_block(
                "db-1",
                BlockSpec::Database(DatabaseSpec {
                    title: "Tasks".into(),
                    columns: vec![],
                    views: vec![DatabaseViewSpec {
                        id: "v-table".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: serde_json::json!({"columns": []}),
                    }],
                    cells: BTreeMap::new(),
                }),
                Some("note"),
                None,
                13,
            )
            .unwrap();
            para(p, "db-row-1", "db-1", ParagraphType::Text, "Row 1", 14);
            for (i, (id, kind, txt)) in [
                ("h2-collapsed", ParagraphType::H2, "Collapsed Section"),
                ("h2-hidden-1", ParagraphType::Text, "Hidden 1"),
                ("h2-hidden-2", ParagraphType::Text, "Hidden 2"),
                ("h2-empty", ParagraphType::H2, "Trailing empty heading"),
            ]
            .into_iter()
            .enumerate()
            {
                para(p, id, "note", kind, txt, 15 + i as u64);
            }
            p.set_block_prop(
                "h2-collapsed",
                "prop:collapsed",
                SessionValue::Any(Any::True),
                19,
            )
            .unwrap();
        });

        let col_x = crate::block_flow::page_geometry(1280.0).column_x;
        let (h_body, h_empty, db) = (
            h.block_rect("h2-with-body"),
            h.block_rect("h2-empty"),
            h.block_rect("db-1"),
        );

        h.move_mouse(col_x + 40.0, TOPBAR_HEIGHT + h_body.y + 10.0, false);
        let f_with = h.frame();
        assert!(
            f_with
                .elements
                .contains_key("page.block.h2-with-body.collapse")
        );
        assert!(f_with.elements.contains_key("overlay.add_block_button"));

        h.move_mouse(col_x + 40.0, TOPBAR_HEIGHT + h_empty.y + 10.0, false);
        let f_empty = h.frame();
        assert!(
            !f_empty
                .elements
                .contains_key("page.block.h2-empty.collapse")
        );
        assert_eq!(
            f_empty.elements["overlay.drag_handle"].bounds.x
                - f_with.elements["overlay.drag_handle"].bounds.x,
            24.0
        );
        // Childless trailing heading has `has_gutter_chevron == false` at layout time and ignores
        // touch gutter halo taps with zero CRDT `prop:collapsed` writeback.
        assert!(h.read(|v| {
            v.flow_layout()
                .unwrap()
                .block("h2-with-body")
                .unwrap()
                .has_gutter_chevron
        }));
        assert!(!h.read(|v| {
            v.flow_layout()
                .unwrap()
                .block("h2-empty")
                .unwrap()
                .has_gutter_chevron
        }));
        let rev_before_tap = h.read(|v| v.page().unwrap().revision());
        assert!(
            h.update(|v, w, _| {
                v.hit_expanded_control_halo(col_x - 28.0, TOPBAR_HEIGHT + h_empty.y + 12.0, w)
            })
            .is_none()
        );
        h.mouse_down(col_x - 12.0, TOPBAR_HEIGHT + h_empty.y + 12.0);
        h.mouse_up(col_x - 12.0, TOPBAR_HEIGHT + h_empty.y + 12.0);
        assert_eq!(h.read(|v| v.page().unwrap().revision()), rev_before_tap);
        assert!(matches!(
            h.content("h2-empty"),
            BlockContent::Paragraph {
                collapsed: false,
                ..
            }
        ));

        // Database header shows drag handle; body rows suppress it.
        h.move_mouse(col_x + 40.0, TOPBAR_HEIGHT + db.y + 12.0, false);
        assert!(h.frame().elements.contains_key("overlay.drag_handle"));
        h.move_mouse(col_x + 40.0, TOPBAR_HEIGHT + db.y + 70.0, false);
        assert!(!h.frame().elements.contains_key("overlay.drag_handle"));

        // `+` on a non-collapsed block with visible children inserts a sibling at `index + 1`.
        let note_before = h.children("note");
        let p_body_slot = note_before.iter().position(|id| id == "p-body").unwrap();
        h.overlay(OverlayEvent::AddBlockBelow("p-body".into()));
        h.frame();
        let note_after = h.children("note");
        assert_eq!(note_after.len(), note_before.len() + 1);
        assert_eq!(h.children("p-body"), vec!["p-nested"]);
        assert_eq!(
            h.caret().map(|(id, _)| id),
            Some(note_after[p_body_slot + 1].clone())
        );

        // Local collapse moves caret from hidden descendant back to parent with 0 CRDT writes.
        let rev_before = h.read(|v| v.page().unwrap().revision());
        h.update(|v, w, cx| {
            v.select_document_range(
                DocumentSelection::caret(DocPoint::new("p-nested", 3)),
                w,
                cx,
            );
            v.dispatch_overlay(OverlayEvent::ToggleCollapsed("p-body".into()), w, cx);
        });
        h.frame();
        assert_eq!(h.caret().map(|(id, _)| id).as_deref(), Some("p-body"));
        assert_eq!(h.read(|v| v.page().unwrap().revision()), rev_before);

        // `+` on a collapsed H2 inserts after all hidden body blocks and leaves a visible caret.
        h.overlay(OverlayEvent::AddBlockBelow("h2-collapsed".into()));
        let after_h2_frame = h.frame();
        let note_after_h2 = h.children("note");
        let h2_pos = note_after_h2
            .iter()
            .position(|id| id == "h2-collapsed")
            .unwrap();
        assert_eq!(note_after_h2[h2_pos + 1], "h2-hidden-1");
        assert_eq!(note_after_h2[h2_pos + 2], "h2-hidden-2");
        let new_after_h2 = note_after_h2[h2_pos + 3].clone();
        assert_eq!(note_after_h2[h2_pos + 4], "h2-empty");
        assert!(h.read(|v| v.flow_layout().unwrap().block(&new_after_h2).is_some()));
        assert!(after_h2_frame.elements.contains_key("page.local_caret"));
        h.type_text("Typed");
        assert_eq!(h.plain(&new_after_h2), "Typed");

        // Typing auto-hides hovered drag handle.
        h.move_mouse(col_x + 40.0, TOPBAR_HEIGHT + h_body.y + 10.0, false);
        h.frame();
        assert!(h.read(|v| v.overlays().hovered_block().is_some()));
        h.press_key("a", Some("a"));
        assert!(h.read(|v| v.overlays().hovered_block().is_none()));
    }

    #[test]
    fn tree_dnd_margin_click_caret_preservation_and_marquee_escape_cancel() {
        let h = Harness::open(|p| {
            for (i, (id, text)) in [("p1", "Alpha"), ("p2", "Beta"), ("p3", "Gamma")]
                .into_iter()
                .enumerate()
            {
                para(p, id, "note", ParagraphType::Text, text, 10 + i as u64);
            }
            list(
                p,
                "target-list",
                "note",
                ListType::Bulleted,
                "Container list",
                None,
                15,
            );
        });

        let (p1, p3, list_rect) = (
            h.block_rect("p1"),
            h.block_rect("p3"),
            h.block_rect("target-list"),
        );
        let col_x = crate::block_flow::page_geometry(1280.0).column_x;
        let layout_w = h.read(|v| v.flow_layout().unwrap().width);

        // Far-margin (`column_x - 80px`) single click places caret at `p1@0`; movement <= 6px keeps it.
        let (far_left_x, p1_mid_y) = (col_x - 80.0, TOPBAR_HEIGHT + p1.y + p1.h * 0.5);
        h.mouse_down(far_left_x, p1_mid_y);
        h.move_mouse(far_left_x + 4.0, p1_mid_y + 2.0, true);
        assert!(!h.frame().elements.contains_key("overlay.page_marquee"));
        h.mouse_up(far_left_x + 4.0, p1_mid_y + 2.0);
        assert_eq!(h.caret(), Some(("p1".into(), 0)));
        assert!(h.read(|v| v.block_selection().is_empty()));
        h.type_text("!");
        assert_eq!(h.plain("p1"), "!Alpha");

        // Far right-margin single click places caret at `p1@end`.
        let far_right_x = col_x + layout_w + 80.0;
        h.mouse_down(far_right_x, p1_mid_y);
        h.mouse_up(far_right_x, p1_mid_y);
        assert_eq!(h.caret(), Some(("p1".into(), 6)));

        // Dragging > 6px enters `block_selection` marquee, and `Escape` cancels and clears selection.
        let (sx, sy) = (col_x - 30.0, TOPBAR_HEIGHT + p1.y + 4.0);
        let (ex, ey) = (col_x + 120.0, TOPBAR_HEIGHT + p3.bottom() - 2.0);
        let rev_before = h.read(|v| v.page().unwrap().revision());
        h.mouse_down(sx, sy);
        h.move_mouse(ex, ey, true);
        let marquee_frame = h.frame();
        assert!(marquee_frame.elements.contains_key("overlay.page_marquee"));
        assert!(audit_frame_snapshot(&marquee_frame).is_empty());
        h.press_key("escape", None);
        assert!(!h.read(|v| v.overlays().marquee_active()));
        assert!(!h.frame().elements.contains_key("overlay.page_marquee"));
        assert!(h.read(|v| v.block_selection().is_empty()));
        assert_eq!(h.read(|v| v.page().unwrap().revision()), rev_before);

        // Completing marquee selection + cross-level group drag moves all 3 blocks into `target-list`.
        h.mouse_down(sx, sy);
        h.move_mouse(ex, ey, true);
        h.frame();
        h.mouse_up(ex, ey);
        assert_eq!(
            h.read(|v| v.block_selection().to_vec()),
            vec!["p1", "p2", "p3"]
        );

        h.drag_to("p2", col_x + 32.0, TOPBAR_HEIGHT + list_rect.bottom() + 2.0);
        assert_eq!(h.children("target-list"), vec!["p1", "p2", "p3"]);
        assert_eq!(
            h.read(|v| v.block_selection().to_vec()),
            vec!["p1", "p2", "p3"]
        );
    }

    #[test]
    fn tree_dnd_edge_auto_scroll_frame_rate_independence_and_motion() {
        for (pointer_y, sign) in [(50.0, -1), (95.0, -1), (400.0, 0), (760.0, 1), (795.0, 1)] {
            let delta = edge_auto_scroll_delta(pointer_y, 48.0, 800.0);
            assert_eq!(delta.signum() as i32 * i32::from(delta != 0.0), sign);
        }
        assert!(
            edge_auto_scroll_delta(840.0, 48.0, 800.0) > edge_auto_scroll_delta(800.0, 48.0, 800.0)
        );
        assert_eq!(
            edge_auto_scroll_delta(1400.0, 48.0, 800.0),
            EDGE_AUTO_SCROLL_MAX_DELTA_PX
        );
        assert_eq!(
            edge_auto_scroll_delta(-600.0, 48.0, 800.0),
            -EDGE_AUTO_SCROLL_MAX_DELTA_PX
        );

        let h = Harness::open(|p| {
            list(p, "todo-1", "note", ListType::Todo, "Check burst", None, 10);
            for i in 0..40 {
                let (id, txt) = (format!("tall-{i}"), format!("Line {i}: paragraph."));
                para(p, &id, "note", ParagraphType::Text, &txt, 20 + i as u64);
            }
        });

        let col_x = crate::block_flow::page_geometry(1280.0).column_x;
        let tall0 = h.block_rect("tall-0");
        h.move_mouse(col_x + 20.0, TOPBAR_HEIGHT + tall0.y + 8.0, false);
        let hb = h.frame().elements["overlay.drag_handle"].bounds;
        h.move_mouse(hb.x + 12.0, hb.y + 12.0, false);

        h.settle(125);
        let mid = h.update(|v, _, cx| v.overlays().handle_stretch_progress(v.now_ms(cx)));
        assert!(mid > 0.1 && mid < 0.99, "mid={mid}");
        h.settle(150);
        let end = h.update(|v, _, cx| v.overlays().handle_stretch_progress(v.now_ms(cx)));
        assert!((end - 1.0).abs() < 1e-3);

        h.overlay(OverlayEvent::ToggleChecked("todo-1".into()));
        let burst_frame = h.settle(240);
        assert!(h.read(|v| v.overlays().todo_pulse_active("todo-1")));
        assert!(audit_frame_snapshot(&burst_frame).is_empty());
        h.settle(400);
        assert!(!h.read(|v| v.overlays().todo_pulse_active("todo-1")));

        // Frame-rate-only edge auto-scroll: 0, 1, or 8 MouseMove events per frame yield identical delta.
        h.overlay(OverlayEvent::DragStart("tall-0".into()));
        h.move_mouse(col_x + 20.0, 790.0, true);
        let mut step_deltas = Vec::new();
        for move_count in [0usize, 1, 8] {
            let before = h.read(|v| v.scroll_y);
            for _ in 0..move_count {
                h.move_mouse(col_x + 20.0, 790.0, true);
            }
            assert_eq!(h.read(|v| v.scroll_y), before);
            h.frame();
            step_deltas.push(h.read(|v| v.scroll_y) - before);
        }
        assert!(step_deltas[0] > 0.0);
        assert!(
            (step_deltas[0] - step_deltas[1]).abs() < 1e-3
                && (step_deltas[0] - step_deltas[2]).abs() < 1e-3
        );
    }

    #[test]
    fn tree_dnd_numbered_list_upward_drag_and_split_merge() {
        let mut page = PageDocSession::new("numbered-list-dnd", 1).unwrap();
        let page_spec = BlockSpec::Page {
            title: "Num".into(),
        };
        let note_spec = BlockSpec::Note { xywh: None };
        page.add_block("page", page_spec, None, None, 1).unwrap();
        page.add_block("note", note_spec, Some("page"), None, 2)
            .unwrap();
        para(&mut page, "p-top", "note", ParagraphType::Text, "Top", 10);
        for (i, id) in ["n1", "n2", "n3"].into_iter().enumerate() {
            let txt = format!("Step {}", i + 1);
            list(
                &mut page,
                id,
                "note",
                ListType::Numbered,
                &txt,
                Some((i + 1) as i32),
                11 + i as u64,
            );
        }

        let orders = |p: &PageDocSession| -> [Option<i64>; 3] {
            let s = p.read_page_snapshot().unwrap();
            ["n1", "n2", "n3"].map(|id| match &s.block(id).unwrap().content {
                BlockContent::List { order, .. } => *order,
                _ => None,
            })
        };

        page.reparent_block("n1", "note", "note", 0, 20).unwrap();
        assert_eq!(orders(&page), [Some(1), Some(1), Some(2)]);
        page.reparent_block("p-top", "note", "note", 2, 21).unwrap();
        assert_eq!(orders(&page), [Some(1), Some(2), Some(1)]);
        page.reparent_block("p-top", "note", "note", 0, 22).unwrap();
        assert_eq!(orders(&page), [Some(1), Some(2), Some(3)]);
    }

    #[test]
    fn tree_dnd_numbered_reorder_renumbers_source_and_target_runs_in_one_undo() {
        let h = Harness::open(|p| {
            for (i, id) in ["a1", "a2", "a3", "a4"].into_iter().enumerate() {
                let text = format!("A{}", i + 1);
                let order = Some(i as i32 + 1);
                list(
                    p,
                    id,
                    "note",
                    ListType::Numbered,
                    &text,
                    order,
                    10 + i as u64,
                );
            }
            para(p, "gap", "note", ParagraphType::Text, "Gap", 20);
            for (i, id) in ["b1", "b2"].into_iter().enumerate() {
                let text = format!("B{}", i + 1);
                let order = Some(i as i32 + 1);
                list(
                    p,
                    id,
                    "note",
                    ListType::Numbered,
                    &text,
                    order,
                    21 + i as u64,
                );
            }
        });
        let ids = ["a1", "a2", "a3", "a4", "b1", "b2"];
        let orders = || {
            ids.map(|id| match h.content(id) {
                BlockContent::List { order, .. } => order,
                _ => None,
            })
        };
        let initial = (h.children("note"), h.children("b1"), orders());
        // (dragged, target parent, slot, note children, b1 children, orders of `ids`)
        for (dragged, parent, slot, note_kids, b1_kids, expected) in [
            (
                &["a1"][..],
                "note",
                3,
                &["a2", "a3", "a1", "a4", "gap", "b1", "b2"][..],
                &[][..],
                [3, 1, 2, 4, 1, 2],
            ),
            (
                &["a4"][..],
                "note",
                0,
                &["a4", "a1", "a2", "a3", "gap", "b1", "b2"][..],
                &[][..],
                [2, 3, 4, 1, 1, 2],
            ),
            (
                &["a2", "a3"][..],
                "note",
                7,
                &["a1", "a4", "gap", "b1", "b2", "a2", "a3"][..],
                &[][..],
                [1, 3, 4, 2, 1, 2],
            ),
            (
                &["b2"][..],
                "note",
                1,
                &["a1", "b2", "a2", "a3", "a4", "gap", "b1"][..],
                &[][..],
                [1, 3, 4, 5, 1, 2],
            ),
            (
                &["a3"][..],
                "b1",
                0,
                &["a1", "a2", "a4", "gap", "b1", "b2"][..],
                &["a3"][..],
                [1, 2, 1, 3, 1, 2],
            ),
        ] {
            let dragged: Vec<String> = dragged.iter().map(|id| id.to_string()).collect();
            h.update(|v, w, cx| v.run_reorder_many(parent, dragged.clone(), slot, w, cx))
                .unwrap();
            h.frame();
            assert_eq!(h.children("note"), note_kids, "{dragged:?}");
            assert_eq!(h.children("b1"), b1_kids, "{dragged:?}");
            assert_eq!(orders(), expected.map(Some::<i64>), "{dragged:?}");
            h.undo();
            let restored = (h.children("note"), h.children("b1"), orders());
            assert_eq!(restored, initial, "one undo restores {dragged:?}");
        }
    }

    #[test]
    fn nested_collapsed_headings_quick_insert_and_drag_drop_undo() {
        let h = Harness::open(|p| {
            for (i, (id, kind, txt)) in [
                ("h1-a", ParagraphType::H1, "Outer H1 A"),
                ("h2-b", ParagraphType::H2, "Nested H2 B"),
                ("body-p", ParagraphType::Text, "Inner body"),
                ("h1-c", ParagraphType::H1, "Next H1 C"),
                ("outside-p", ParagraphType::Text, "Outside paragraph"),
            ]
            .into_iter()
            .enumerate()
            {
                para(p, id, "note", kind, txt, 10 + i as u64);
            }
            for (i, id) in ["h1-a", "h2-b"].into_iter().enumerate() {
                let v = SessionValue::Any(Any::True);
                p.set_block_prop(id, "prop:collapsed", v, 20 + i as u64)
                    .unwrap();
            }
        });
        let collapsed = |id: &str| {
            matches!(
                h.content(id),
                BlockContent::Paragraph {
                    collapsed: true,
                    ..
                }
            )
        };
        let initial = vec!["h1-a", "h2-b", "body-p", "h1-c", "outside-p"];
        assert_eq!(h.children("note"), initial);
        assert!(collapsed("h1-a") && collapsed("h2-b"));

        // (a) Real window-level hover + click on `overlay.add_block_button` of `h1-a` expands
        // BOTH `h1-a` and `h2-b` in 1 undo step, renders the new paragraph visibly on the next
        // frame with active typing focus, and 1 Undo re-collapses both.
        let col_x = crate::block_flow::page_geometry(1280.0).column_x;
        let h1_a = h.block_rect("h1-a");
        h.hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(col_x + 40.0), px(TOPBAR_HEIGHT + h1_a.y + 12.0)),
            pressed_button: None,
            modifiers: Modifiers::none(),
        }));
        let hover_h1 = h.frame();
        let plus = hover_h1.elements["overlay.add_block_button"].bounds;
        h.hw.simulate_click(point(
            px(plus.x + plus.width * 0.5),
            px(plus.y + plus.height * 0.5),
        ));
        let after_plus = h.frame();
        let kids = h.children("note");
        assert_eq!(kids.len(), initial.len() + 1);
        let inserted_id = kids[3].clone();
        assert_eq!(&kids[0..3], ["h1-a", "h2-b", "body-p"]);
        assert_eq!(kids[4], "h1-c");
        assert!(!collapsed("h1-a") && !collapsed("h2-b"));
        assert!(h.read(|v| v.flow_layout().unwrap().block(&inserted_id).is_some()));
        assert_eq!(h.caret().map(|(id, _)| id), Some(inserted_id));
        assert!(after_plus.elements.contains_key("page.local_caret"));
        h.undo();
        assert_eq!(h.children("note"), initial);
        assert!(collapsed("h1-a") && collapsed("h2-b"));

        // (b) Real window-level mouse drag from `outside-p`'s `overlay.drag_handle` into the slot
        // before `h1-c` expands BOTH `h1-a` and `h2-b` in 1 undo step, renders `outside-p`
        // visibly, and 1 Undo restores order + both collapsed states.
        let h1_a = h.block_rect("h1-a");
        let outside = h.block_rect("outside-p");
        h.hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(col_x + 40.0), px(TOPBAR_HEIGHT + outside.y + 10.0)),
            pressed_button: None,
            modifiers: Modifiers::none(),
        }));
        let hover_out = h.frame();
        let handle = hover_out.elements["overlay.drag_handle"].bounds;
        let start_pt = point(
            px(handle.x + handle.width * 0.5),
            px(handle.y + handle.height * 0.5),
        );
        let drop_pt = point(px(col_x + 10.0), px(TOPBAR_HEIGHT + h1_a.bottom() + 2.0));
        h.hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: start_pt,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }));
        h.frame();
        h.hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: drop_pt,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::none(),
        }));
        h.frame();
        h.hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: drop_pt,
            modifiers: Modifiers::none(),
            click_count: 1,
        }));
        h.frame();
        assert_eq!(
            h.children("note"),
            vec!["h1-a", "h2-b", "body-p", "outside-p", "h1-c"]
        );
        assert!(!collapsed("h1-a") && !collapsed("h2-b"));
        assert!(h.read(|v| v.flow_layout().unwrap().block("outside-p").is_some()));
        h.undo();
        assert_eq!(h.children("note"), initial);
        assert!(collapsed("h1-a") && collapsed("h2-b"));
    }

    #[test]
    fn tree_dnd_drop_target_nesting_and_subtree_lower_half() {
        let h = Harness::open(|p| {
            para(p, "plain-p", "note", ParagraphType::Text, "Plain para", 10);
            para(
                p,
                "quote-p",
                "note",
                ParagraphType::Quote,
                "Quote block",
                11,
            );
            p.add_block(
                "callout-empty",
                BlockSpec::Callout {
                    icon: "\u{1F4A1}".into(),
                    background_color: None,
                },
                Some("note"),
                None,
                12,
            )
            .unwrap();
            p.add_block(
                "callout-pop",
                BlockSpec::Callout {
                    icon: "\u{1F4CC}".into(),
                    background_color: None,
                },
                Some("note"),
                None,
                13,
            )
            .unwrap();
            para(
                p,
                "callout-child",
                "callout-pop",
                ParagraphType::Text,
                "Inside callout",
                14,
            );
            list(
                p,
                "empty-list",
                "note",
                ListType::Bulleted,
                "Empty bullet",
                None,
                15,
            );
            list(
                p,
                "parent-list",
                "note",
                ListType::Bulleted,
                "Parent bullet",
                None,
                16,
            );
            para(
                p,
                "child-1",
                "parent-list",
                ParagraphType::Text,
                "Child 1",
                17,
            );
            para(
                p,
                "child-2",
                "parent-list",
                ParagraphType::Text,
                "Child 2",
                18,
            );
            para(p, "mover", "note", ParagraphType::Text, "Dragged block", 19);
        });

        let col_x = crate::block_flow::page_geometry(1280.0).column_x;
        let layout_w = h.read(|v| v.flow_layout().unwrap().width);
        let initial_note = h.children("note");

        // 1. Plain paragraph, quote, and empty callout never accept direct `in` drops even at
        // indented pointer X (+40px); indicator stays at depth 0 and drop lands as sibling.
        for (target_id, expected_idx) in [("plain-p", 1usize), ("quote-p", 2), ("callout-empty", 3)]
        {
            let rect = h.block_rect(target_id);
            let hover_x = col_x + 40.0;
            let hover_y = TOPBAR_HEIGHT + rect.bottom() + 1.0;
            h.overlay(OverlayEvent::DragStart("mover".into()));
            h.frame();
            h.move_mouse(hover_x, hover_y, true);
            let f = h.frame();
            let ind = f.elements["overlay.drop_indicator"].bounds;
            assert!(
                (ind.x - col_x).abs() < 1.0 && (ind.width - layout_w).abs() < 1.0,
                "{target_id}: expected depth-0 indicator, got {ind:?}"
            );
            h.mouse_up(hover_x, hover_y);
            assert!(
                h.children(target_id).is_empty(),
                "{target_id} must not accept direct `in` drop"
            );
            assert_eq!(h.children("note")[expected_idx], "mover");
            h.undo();
            assert_eq!(h.children("note"), initial_note);
        }

        // 2. Populated callout still allows dropping before its existing child (depth 1).
        let callout_child = h.block_rect("callout-child");
        h.drag_to("mover", col_x + 32.0, TOPBAR_HEIGHT + callout_child.y + 4.0);
        assert_eq!(h.children("callout-pop"), vec!["mover", "callout-child"]);
        h.undo();
        assert_eq!(h.children("callout-pop"), vec!["callout-child"]);

        // 3. Empty list accepts `in` drop at indented X (+32px) and sibling drop at depth-0 X (+8px).
        let empty_list = h.block_rect("empty-list");
        h.overlay(OverlayEvent::DragStart("mover".into()));
        h.frame();
        h.move_mouse(
            col_x + 32.0,
            TOPBAR_HEIGHT + empty_list.bottom() + 1.0,
            true,
        );
        let ind_in = h.frame().elements["overlay.drop_indicator"].bounds;
        assert!((ind_in.x - (col_x + 24.0)).abs() < 1.0);
        h.mouse_up(col_x + 32.0, TOPBAR_HEIGHT + empty_list.bottom() + 1.0);
        assert_eq!(h.children("empty-list"), vec!["mover"]);
        h.undo();
        assert!(h.children("empty-list").is_empty());

        // 4. Parent with visible children (`parent-list` -> `[child-1, child-2]`):
        //    (a) Lower half of `parent-list` at parent indent (+8px) -> depth-0 indicator below
        //        the entire subtree (`child-2.bottom()`) and drop lands after `parent-list`.
        //    (b) Lower half of `parent-list` at child indent (+32px) -> depth-1 indicator between
        //        `parent-list` and `child-1` and drop lands at `parent-list[0]`.
        //    (c) Upper half of `child-1` even at depth-0 X (+8px) -> depth-1 indicator between
        //        `parent-list` and `child-1` and drop lands at `parent-list[0]`.
        let parent_rect = h.block_rect("parent-list");
        let child1_rect = h.block_rect("child-1");
        let child2_rect = h.block_rect("child-2");
        let lower_half_y = TOPBAR_HEIGHT + parent_rect.bottom() - 2.0;
        let child1_upper_y = TOPBAR_HEIGHT + child1_rect.y + 4.0;

        // (a) Drag `plain-p` onto lower half of `parent-list` at parent indent (+8px).
        h.overlay(OverlayEvent::DragStart("plain-p".into()));
        h.frame();
        h.move_mouse(col_x + 8.0, lower_half_y, true);
        let ind_after_subtree = h.frame().elements["overlay.drop_indicator"].bounds;
        assert!(
            (ind_after_subtree.x - col_x).abs() < 1.0
                && (ind_after_subtree.width - layout_w).abs() < 1.0
                && ind_after_subtree.y > TOPBAR_HEIGHT + child2_rect.bottom() - 2.0,
            "expected depth-0 indicator below subtree, got {ind_after_subtree:?} (child2.bottom={})",
            TOPBAR_HEIGHT + child2_rect.bottom()
        );
        h.mouse_up(col_x + 8.0, lower_half_y);
        assert_eq!(h.children("parent-list"), vec!["child-1", "child-2"]);
        let note_after = h.children("note");
        let p_pos = note_after
            .iter()
            .position(|id| id == "parent-list")
            .unwrap();
        assert_eq!(note_after[p_pos + 1], "plain-p");
        h.undo();
        assert_eq!(h.children("note"), initial_note);

        // (b) Drag `plain-p` onto lower half of `parent-list` at child indent (+32px).
        h.overlay(OverlayEvent::DragStart("plain-p".into()));
        h.frame();
        h.move_mouse(col_x + 32.0, lower_half_y, true);
        let ind_first_child = h.frame().elements["overlay.drop_indicator"].bounds;
        assert!(
            (ind_first_child.x - (col_x + 24.0)).abs() < 1.0
                && (ind_first_child.width - (layout_w - 24.0)).abs() < 1.0
                && ind_first_child.y < TOPBAR_HEIGHT + child1_rect.y,
            "expected depth-1 indicator before child-1, got {ind_first_child:?}"
        );
        h.mouse_up(col_x + 32.0, lower_half_y);
        assert_eq!(
            h.children("parent-list"),
            vec!["plain-p", "child-1", "child-2"]
        );
        h.undo();
        assert_eq!(h.children("parent-list"), vec!["child-1", "child-2"]);
        assert_eq!(h.children("note"), initial_note);

        // (c) Drag `plain-p` onto upper half of `child-1` at depth-0 X (+8px).
        h.overlay(OverlayEvent::DragStart("plain-p".into()));
        h.frame();
        h.move_mouse(col_x + 8.0, child1_upper_y, true);
        let ind_before_c1 = h.frame().elements["overlay.drop_indicator"].bounds;
        assert!(
            (ind_before_c1.x - (col_x + 24.0)).abs() < 1.0
                && ind_before_c1.y < TOPBAR_HEIGHT + child1_rect.y,
            "expected depth-1 indicator before child-1, got {ind_before_c1:?}"
        );
        h.mouse_up(col_x + 8.0, child1_upper_y);
        assert_eq!(
            h.children("parent-list"),
            vec!["plain-p", "child-1", "child-2"]
        );
        h.undo();
        assert_eq!(h.children("parent-list"), vec!["child-1", "child-2"]);
        assert_eq!(h.children("note"), initial_note);
    }

    #[test]
    fn add_block_below_a_transcription_callout_puts_the_paragraph_after_the_attachment() {
        let h = Harness::open(|p| {
            let audio = BlockSpec::Attachment {
                name: "Audio.opus".into(),
                size: 1,
                mime_type: "audio/opus".into(),
                source_id: "blob".into(),
                caption: String::new(),
                embed: true,
            };
            p.add_block("audio", audio, Some("note"), None, 10).unwrap();
            p.add_raw_block(
                "tr",
                "affine:transcription",
                1,
                Vec::new(),
                Some("audio"),
                None,
                11,
            )
            .unwrap();
            let callout = BlockSpec::Callout {
                icon: "\u{1F4AC}".into(),
                background_color: None,
            };
            p.add_block("callout", callout, Some("tr"), None, 12)
                .unwrap();
            para(p, "line", "callout", ParagraphType::Text, "Hi", 13);
        });
        h.frame();
        h.overlay(OverlayEvent::AddBlockBelow("callout".into()));
        h.frame();
        let note = h.children("note");
        assert_eq!(note.len(), 2);
        assert_eq!(note[0], "audio");
        assert_eq!(h.children("tr"), vec!["callout"]);
        assert_eq!(h.caret().map(|(id, _)| id), Some(note[1].clone()));
    }
}
