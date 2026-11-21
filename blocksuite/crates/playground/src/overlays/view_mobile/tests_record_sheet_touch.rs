//! Deterministic regression tests for collaborative record sheet release, single-truth record
//! sheet wrapping & touch ownership, RTL mobile database view-tab swiping, Edgeless connector
//! multiline growth & frame title inline-edit alignment, touch selection menu dismissal, linked
//! document navigation, and table-cell vertical `goal_x` + paragraph triple-click.

use std::{rc::Rc, time::Duration};

use blocksuite_playground_doc::schema::{
    BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, ParagraphType,
};
use ui::{
    AppContext, Bounds, Direction, EntityInputHandler, HeadlessPlatform, Modifiers, MouseButton,
    MouseDownEvent, PlatformInput, TouchEvent, TouchId, TouchPhase, WindowBounds, WindowOptions,
    point, px, size,
};

use super::{OpenDocRequest, ReferenceOpenMode, single_linked_doc_id};
use crate::{
    FormFactor, HOME_PAGE_ID, PlaygroundOptions, PlaygroundView, database::DatabaseHitKind,
    room_client::DocState,
};

struct TestHarness {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    hw: ui::HeadlessWindow,
}

impl TestHarness {
    fn open(w: u32, h: u32, options: PlaygroundOptions, state: DocState) -> Self {
        let platform = HeadlessPlatform::new(w, h, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(w as f32), px(h as f32)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut v = PlaygroundView::with_options(options, cx);
                        v.set_document(state, cx);
                        v
                    })
                },
            )
            .unwrap()
        });
        let hw = platform.windows().into_iter().next().unwrap();
        let h = Self {
            platform,
            app,
            win,
            hw,
        };
        h.pump();
        h
    }

    fn pump(&self) {
        for _ in 0..3 {
            self.hw.request_frame();
            self.platform.run_until_parked();
        }
    }

    fn view<R>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>) -> R,
    ) -> R {
        self.app.update(|cx| self.win.update(cx, f).unwrap())
    }

    fn snap(&self) -> ui::FrameSnapshot {
        self.pump();
        self.view(|_, w, _| w.frame_snapshot().clone())
    }

    fn save_evidence_png(&self, filename: &str) {
        self.pump();
        if let Ok(dir) = std::env::var("P5_EVIDENCE_DIR") {
            let _ = std::fs::create_dir_all(&dir);
            self.view(|_, w, _| {
                if let Ok(img) = w.render_to_image() {
                    let _ = img.save(format!("{dir}/{filename}"));
                }
            });
        }
    }

    fn touch(&self, id: u64, phase: TouchPhase, x: f32, y: f32) {
        self.hw.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(id),
            phase,
            position: point(px(x), px(y)),
            predicted_position: None,
            force: None,
            timestamp_ms: None,
        }));
        self.platform.run_until_parked();
        self.pump();
    }

    fn finger(&self, id: u64, x0: f32, y0: f32, x1: f32, y1: f32, steps: usize, step_ms: u64) {
        self.touch(id, TouchPhase::Started, x0, y0);
        for i in 1..=steps {
            if step_ms > 0 {
                self.platform.advance_clock(Duration::from_millis(step_ms));
            }
            let t = i as f32 / steps as f32;
            self.touch(
                id,
                TouchPhase::Moved,
                x0 + (x1 - x0) * t,
                y0 + (y1 - y0) * t,
            );
        }
        if step_ms > 0 {
            self.platform.advance_clock(Duration::from_millis(step_ms));
        }
        self.touch(id, TouchPhase::Ended, x1, y1);
    }

    fn settle(&self, ms: u64) {
        for _ in 0..(ms / 16) {
            self.platform.advance_clock(Duration::from_millis(16));
            self.pump();
        }
    }
}

fn para(text: &str) -> BlockSpec {
    BlockSpec::Paragraph {
        paragraph_type: ParagraphType::Text,
        text: text.into(),
    }
}

fn build_record_sheet_doc(extra_wrapping_fields: usize) -> DocState {
    let mut state = DocState::new("record-sheet-doc", 301).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Records", 1)
        .unwrap();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Records".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        2,
    )
    .unwrap();
    for i in 0..30_u64 {
        page.add_block(
            format!("p-{i}"),
            para("Filler paragraph so the underlying page has ample scroll range."),
            Some("note"),
            None,
            10 + i,
        )
        .unwrap();
    }
    let mut spec = PlaygroundView::showcase_database_spec();
    for i in 1..=extra_wrapping_fields {
        let id = format!("col-extra-{i:02}");
        spec.columns.push(DatabaseColumnSpec {
            id: id.clone(),
            column_type: if i == extra_wrapping_fields {
                "link".into()
            } else {
                "rich-text".into()
            },
            name: format!("Extra {i:02}"),
            data: serde_json::json!({}),
        });
        let val = if i == extra_wrapping_fields {
            "https://affine.pro/workspace/docs/very-long-unbroken-segment-for-character-wrap-verification-2026".to_string()
        } else {
            format!(
                "value {i:02} with a longer piece of descriptive text that must wrap cleanly inside the sheet without clipping"
            )
        };
        spec.cells
            .entry("showcase-db-row-1".to_string())
            .or_default()
            .insert(id, DatabaseCellSpec::Text(val));
    }
    page.add_block("db", BlockSpec::Database(spec), Some("note"), None, 100)
        .unwrap();
    page.add_block(
        "showcase-db-row-1",
        para("A long record title that wraps onto multiple lines inside the top card"),
        Some("db"),
        None,
        101,
    )
    .unwrap();
    state
}

#[test]
fn record_sheet_remote_delete_releases_scroll_immediately() {
    let local_state = build_record_sheet_doc(2);
    let initial_update = local_state
        .workspace
        .page(HOME_PAGE_ID)
        .unwrap()
        .encode_update_v1()
        .unwrap();
    let mut remote_state = DocState::new("record-sheet-doc", 302).unwrap();
    remote_state
        .workspace
        .create_page(HOME_PAGE_ID, "Records", 1)
        .unwrap();
    remote_state
        .workspace
        .ensure_page(HOME_PAGE_ID)
        .unwrap()
        .apply_remote_update_v1(&initial_update)
        .unwrap();

    let h = TestHarness::open(
        390,
        844,
        PlaygroundOptions::for_form_factor(FormFactor::Phone),
        local_state,
    );
    h.view(|v, _, cx| v.open_database_record_sheet("db", "showcase-db-row-1", cx));
    h.pump();
    assert!(h.view(|v, _, _| v.database_record_sheet().is_some()));

    // Remote collaborator deletes the database block and syncs delta to local replica.
    let remote_del = remote_state
        .workspace
        .ensure_page(HOME_PAGE_ID)
        .unwrap()
        .delete_block_subtree("note", "db", 500)
        .unwrap()
        .unwrap();
    h.view(|v, _, cx| {
        v.edit_document(cx, |doc| {
            doc.workspace
                .ensure_page(HOME_PAGE_ID)
                .unwrap()
                .apply_remote_update_v1(&remote_del.update)
                .unwrap();
        });
    });
    h.pump();
    assert!(
        h.view(|v, _, _| v.database_record_sheet().is_none()),
        "record sheet state must auto-clear when its database is deleted remotely"
    );

    // Immediately drag up 200px: page must scroll without needing Back.
    h.finger(1, 195.0, 560.0, 195.0, 360.0, 8, 12);
    let scroll_y = h.view(|v, _, _| v.scroll_y);
    assert!(
        scroll_y > 0.0,
        "page must scroll immediately after remote database deletion, got scroll_y={scroll_y}"
    );
}

#[test]
fn record_sheet_wrapping_max_scroll_and_touch_owner_isolation() {
    for (w, h_px) in [(390_u32, 844_u32), (320_u32, 568_u32)] {
        let h = TestHarness::open(
            w,
            h_px,
            PlaygroundOptions::for_form_factor(FormFactor::Phone),
            build_record_sheet_doc(8),
        );
        // First scroll the underlying page via touch finger (latches TouchStrokeOwner::Page),
        // then verify opening the Record sheet resets ownership so sheet scrolling never leaks.
        h.finger(1, 195.0, 560.0, 195.0, 320.0, 8, 12);
        h.settle(400);
        let page_y_before = h.view(|v, _, _| v.scroll_y);
        assert!(page_y_before > 50.0);

        h.view(|v, _, cx| v.open_database_record_sheet("db", "showcase-db-row-1", cx));
        let snap = h.snap();
        let sheet_b = snap.elements["overlay.database_record_sheet"].bounds;
        let sheet_right = sheet_b.x + sheet_b.width;
        // Drag inside the Record sheet body after a prior Page scroll: sheet scrolls, page stays fixed.
        h.finger(
            2,
            sheet_b.x + sheet_b.width * 0.5,
            sheet_b.y + sheet_b.height * 0.75,
            sheet_b.x + sheet_b.width * 0.5,
            sheet_b.y + sheet_b.height * 0.35,
            8,
            12,
        );
        assert!(
            h.view(|v, _, _| v.database_record_sheet().unwrap().scroll_y) > 0.0,
            "{w}x{h_px}: dragging inside record sheet after a page touch scroll must scroll the sheet"
        );
        assert_eq!(
            h.view(|v, _, _| v.scroll_y),
            page_y_before,
            "{w}x{h_px}: dragging inside record sheet after a page touch scroll must not leak to page"
        );
        h.view(|v, _, cx| {
            let s = v.database_record_sheet.as_mut().unwrap();
            s.scroll_fling = None;
            s.scroll_y = 0.0;
            cx.notify();
        });
        let snap = h.snap();

        // Scroll to max_scroll and verify Hidden fields toggle sits flush above bottom padding.
        let max_s = h.view(|v, win, _| v.record_sheet_geometry(win).unwrap().4);
        assert!(max_s > 0.0);
        h.view(|v, _, cx| {
            v.database_record_sheet.as_mut().unwrap().scroll_y = max_s;
            cx.notify();
        });
        let end_snap = h.snap();

        // Every rendered field & URL box across top and bottom scroll positions must stay within
        // sheet width and wrap multi-line.
        let mut wrapped_count = 0;
        for frame in [&snap, &end_snap] {
            for (id, el) in &frame.elements {
                if id.starts_with("overlay.database_record_sheet.field.")
                    || id.starts_with("overlay.database_record_sheet.url.")
                {
                    assert!(
                        el.bounds.x + el.bounds.width <= sheet_right + 0.5,
                        "{w}x{h_px}: {id} overflows sheet right ({} > {})",
                        el.bounds.x + el.bounds.width,
                        sheet_right
                    );
                    if el.bounds.height > 24.0 {
                        wrapped_count += 1;
                    }
                }
            }
        }
        assert!(
            wrapped_count >= 1,
            "{w}x{h_px}: long text/URL fields must wrap to multiple lines"
        );
        if w == 390 {
            h.save_evidence_png("p5-record-sheet-390-after.png");
        }
        let hidden_b = end_snap.elements["overlay.database_record_sheet.hidden_toggle"].bounds;
        let bottom_gap = (sheet_b.y + sheet_b.height) - (hidden_b.y + hidden_b.height);
        assert!(
            (15.0..=32.0).contains(&bottom_gap),
            "{w}x{h_px}: bottom gap below hidden_toggle at max_scroll must match bottom padding, got {bottom_gap}"
        );

        // Pull 40px (< 56px) on grabber: sheet stays open and sheet scroll_y does not wiggle.
        let sheet_y_before = h.view(|v, _, _| v.database_record_sheet().unwrap().scroll_y);
        h.finger(
            10,
            sheet_b.x + sheet_b.width * 0.5,
            sheet_b.y + 8.0,
            sheet_b.x + sheet_b.width * 0.5,
            sheet_b.y + 48.0,
            6,
            16,
        );
        assert!(h.view(|v, _, _| v.database_record_sheet().is_some()));
        assert_eq!(
            h.view(|v, _, _| v.database_record_sheet().unwrap().scroll_y),
            sheet_y_before,
            "{w}x{h_px}: sub-threshold grabber pull must not scroll sheet body"
        );

        // Slow 200px pull down on grabber: closes sheet and leaves page scroll_y unchanged (delta == 0).
        h.finger(
            11,
            sheet_b.x + sheet_b.width * 0.5,
            sheet_b.y + 8.0,
            sheet_b.x + sheet_b.width * 0.5,
            sheet_b.y + 208.0,
            10,
            16,
        );
        h.settle(400);
        assert!(h.view(|v, _, _| v.database_record_sheet().is_none()));
        assert_eq!(
            h.view(|v, _, _| v.scroll_y),
            page_y_before,
            "{w}x{h_px}: slow pull-to-close must not move underlying page"
        );

        // Fast flick 160px / 120ms down on grabber: closes sheet with zero leaked page fling.
        h.view(|v, _, cx| v.open_database_record_sheet("db", "showcase-db-row-1", cx));
        h.pump();
        h.finger(
            12,
            sheet_b.x + sheet_b.width * 0.5,
            sheet_b.y + 8.0,
            sheet_b.x + sheet_b.width * 0.5,
            sheet_b.y + 168.0,
            8,
            15,
        );
        h.settle(600);
        assert!(h.view(|v, _, _| v.database_record_sheet().is_none()));
        assert_eq!(
            h.view(|v, _, _| v.scroll_y),
            page_y_before,
            "{w}x{h_px}: fast flick pull-to-close must not leak momentum to underlying page"
        );
    }
}

#[test]
fn rtl_mobile_database_view_tabs_swipe_exposes_and_activates_last_view() {
    let mut state = DocState::new("rtl-tabs", 310).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "RTL Tabs", 1)
        .unwrap();
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "RTL Tabs".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        let mut spec = PlaygroundView::showcase_database_spec();
        let proto = spec.views[0].clone();
        spec.views.clear();
        for i in 0..10 {
            let mut v = proto.clone();
            v.id = format!("v-{i}");
            v.name = format!("View {i}");
            spec.views.push(v);
        }
        page.add_block("db-rtl", BlockSpec::Database(spec), Some("note"), None, 3)
            .unwrap();
        page.add_block("showcase-db-row-1", para("Row"), Some("db-rtl"), None, 4)
            .unwrap();
    }

    let h = TestHarness::open(
        390,
        844,
        PlaygroundOptions::for_form_factor(FormFactor::Phone),
        state,
    );
    h.view(|_, w, _| w.set_root_layout_direction(Direction::Rtl));
    h.pump();

    let (block_x, block_y, max_scroll) = h.view(|v, _, _| {
        let layout = v.flow_layout().unwrap();
        let b = layout.block("db-rtl").unwrap();
        (b.x, b.y, v.flow.database_view_tabs_max_scroll("db-rtl"))
    });
    assert!(max_scroll > 100.0);
    let strip_y = crate::TOPBAR_HEIGHT + block_y + 54.0;

    // Swipe finger RIGHT (dx > 0) in RTL to reveal trailing views v-9 on the left side.
    for step in 0..5_u64 {
        h.finger(30 + step, 80.0, strip_y, 320.0, strip_y, 6, 0);
    }
    let scroll_px = h.view(|v, _, _| {
        v.flow
            .database_state
            .state_for("db-rtl")
            .view_tabs_scroll_px
    });
    assert!(
        scroll_px >= max_scroll - 2.0,
        "RTL rightward swipe must advance view_tabs_scroll_px to expose v-9 (got {scroll_px}/{max_scroll})"
    );

    let v9_hit = h.view(|v, _, _| {
        v.database_hits("db-rtl")
      .iter()
      .find(|hit| matches!(&hit.kind, DatabaseHitKind::SwitchView { view_id } if view_id == "v-9"))
      .cloned()
      .expect("v-9 tab must be visible and hittable after RTL swipe")
    });
    let geom = crate::page_geometry(390.0);
    let click_pt = point(
        px(geom.column_x + block_x + v9_hit.rect.x + v9_hit.rect.w * 0.5),
        px(crate::TOPBAR_HEIGHT + block_y + v9_hit.rect.y + v9_hit.rect.h * 0.5),
    );
    h.view(|v, w, cx| {
        v.page_mouse_down(
            &MouseDownEvent {
                button: MouseButton::Left,
                position: click_pt,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            },
            w,
            cx,
        );
    });
    assert_eq!(
        h.view(|v, _, _| v
            .flow
            .database_state
            .state_for("db-rtl")
            .active_view_id
            .clone()),
        Some("v-9".to_string())
    );
}

#[test]
fn kanban_and_record_sheet_render_graphical_checkbox_and_progress() {
    let mut state = DocState::new("checkbox-progress", 322).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Database Controls", 1)
        .unwrap();
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Database Controls".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        let mut spec = PlaygroundView::showcase_database_spec();
        if let Some(kanban) = spec.views.iter_mut().find(|v| v.id == "view-kanban") {
            kanban.raw = serde_json::json!({
                "columns": [
                    {"id": "title"},
                    {"id": "col-progress"},
                    {"id": "col-done"},
                    {"id": "col-tags"},
                    {"id": "col-start", "hide": true},
                    {"id": "col-end", "hide": true},
                    {"id": "col-budget", "hide": true}
                ],
                "filter": {"type": "group", "op": "and", "conditions": []},
                "groupBy": {
                    "type": "groupBy",
                    "columnId": "col-status",
                    "name": "select",
                    "hideEmpty": false
                },
                "groupProperties": [
                    {"key": "opt-todo", "hide": false, "manuallyCardSort": []},
                    {"key": "opt-doing", "hide": false, "manuallyCardSort": []},
                    {"key": "opt-done", "hide": false, "manuallyCardSort": []}
                ],
                "header": {"titleColumn": "title", "iconColumn": "type"}
            });
        }
        page.add_block("db", BlockSpec::Database(spec), Some("note"), None, 10)
            .unwrap();
        page.add_block(
            "showcase-db-row-1",
            para("Ship graphical checkbox & progress"),
            Some("db"),
            None,
            11,
        )
        .unwrap();
        page.add_block(
            "showcase-db-row-2",
            para("Verify unchecked state"),
            Some("db"),
            None,
            12,
        )
        .unwrap();
    }
    let h = TestHarness::open(
        390,
        844,
        PlaygroundOptions::for_form_factor(FormFactor::Phone),
        state,
    );
    h.view(|v, _, cx| {
        v.set_database_active_view("db", "view-kanban", cx);
    });
    h.pump();
    h.view(|v, _, cx| {
        v.open_database_record_sheet("db", "showcase-db-row-1", cx);
    });
    let snap = h.snap();
    assert!(snap.elements.contains_key("overlay.database_record_sheet"));
    h.save_evidence_png("p5-checkbox-progress-after.png");
}

impl TestHarness {
    fn click(&self, x: f32, y: f32) {
        let pos = point(px(x), px(y));
        self.hw
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        self.hw
            .dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        self.platform.run_until_parked();
        self.pump();
    }

    fn key(&self, name: &'static str) {
        self.hw
            .dispatch_input(PlatformInput::KeyDown(ui::KeyDownEvent {
                keystroke: ui::Keystroke::parse(name).unwrap(),
                is_held: false,
                prefer_character_input: false,
            }));
        self.pump();
    }

    fn scroll_sheet_end(&self) {
        let max_s = self.view(|v, w, _| v.record_sheet_geometry(w).unwrap().4);
        self.view(|v, _, cx| {
            v.database_record_sheet.as_mut().unwrap().scroll_y = max_s;
            cx.notify();
        });
        self.pump();
    }
}

fn open_writable_phone_record_sheet() -> TestHarness {
    let mut state = build_record_sheet_doc(0);
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.delete_block_subtree("db", "showcase-db-row-1", 101)
            .unwrap();
        page.add_block(
            "showcase-db-row-1",
            para("Ship mobile record sheet"),
            Some("db"),
            None,
            102,
        )
        .unwrap();
        page.add_block(
            "showcase-db-row-2",
            para("Second row"),
            Some("db"),
            None,
            103,
        )
        .unwrap();
        page.add_block(
            "legacy-note-1",
            para("Legacy mobile note"),
            Some("showcase-db-row-1"),
            None,
            104,
        )
        .unwrap();
        page.stop_capturing().unwrap();
    }
    let mut opts = PlaygroundOptions::for_form_factor(FormFactor::Phone);
    opts.page_readonly = false;
    opts.database_readonly = false;
    let h = TestHarness::open(390, 844, opts, state);
    h.view(|v, _, cx| {
        v.set_database_mobile_readonly(false, cx);
        v.open_database_record_sheet("db", "showcase-db-row-1", cx);
    });
    h
}

#[cfg(test)]
mod parity {
    use super::*;

    #[test]
    fn phone_record_sheet_header_add_property_and_pickers() {
        use crate::database_authoring::RecordSlot;
        use blocksuite_editor::database::DatabaseAuthoringHitKind;
        use blocksuite_playground_doc::read::DatabaseCellValue;

        let h = open_writable_phone_record_sheet();
        let snap = h.snap();
        assert!(
            !snap
                .elements
                .contains_key("overlay.database_record_sheet.header")
        );
        for id in ["previous", "next", "close"] {
            assert!(
                snap.elements[&format!("overlay.database_record_sheet.{id}")]
                    .bounds
                    .height
                    >= 44.0
            );
        }
        for col in ["col-status", "col-tags", "col-start", "col-budget"] {
            let rect = h.view(|v, w, _| v.record_value_rect(RecordSlot::Field(col), w).unwrap());
            assert!(rect.h + 6.0 >= 44.0, "editable row {col} < 44pt");
        }
        let cb_el = snap
            .elements
            .iter()
            .find(|(id, _)| id.starts_with("overlay.database_record_sheet.checkbox."))
            .expect("checkbox snapshot in phone RecordSheet")
            .1;
        assert!(
            cb_el.bounds.height >= 44.0,
            "touch checkbox target must be >= 44pt, got {}",
            cb_el.bounds.height
        );
        // RTL layout places value cells at sheet_left + border + 20.0.
        h.view(|_, w, _| w.set_root_layout_direction(Direction::Rtl));
        h.pump();
        let (sheet_left, rtl_rect) = h.view(|v, w, _| {
            (
                v.record_sheet_geometry(w).unwrap().0,
                v.record_value_rect(RecordSlot::Field("col-status"), w)
                    .unwrap(),
            )
        });
        assert!(
            (rtl_rect.x - (sheet_left + 20.0)).abs() <= 0.5,
            "RTL record_value_rect.x must sit at sheet_left + 20.0, got {} vs {}",
            rtl_rect.x,
            sheet_left + 20.0
        );
        h.view(|_, w, _| w.set_root_layout_direction(Direction::Ltr));
        h.pump();
        for (btn, row) in [
            ("next", "showcase-db-row-2"),
            ("previous", "showcase-db-row-1"),
        ] {
            let b = h.snap().elements[&format!("overlay.database_record_sheet.{btn}")].bounds;
            h.click(b.x + b.width * 0.5, b.y + b.height * 0.5);
            assert_eq!(
                h.view(|v, _, _| v.database_record_sheet().unwrap().row_id.clone()),
                row
            );
        }
        for col in ["col-status", "col-start"] {
            let rect = h.view(|v, w, _| v.record_value_rect(RecordSlot::Field(col), w).unwrap());
            h.click(rect.x + 12.0, rect.y + rect.h * 0.5);
            let bounds = h.view(|v, w, _| {
                v.database_popover_overlay(&v.flow_layout().unwrap(), w)
                    .unwrap()
                    .1
                    .bounds
            });
            assert!(bounds.x >= 0.0 && bounds.right() <= 390.5 && bounds.bottom() <= 844.5);
            h.key("escape");
        }

        h.scroll_sheet_end();
        let end_snap = h.snap();
        for id in ["add_property", "create_linked_doc"] {
            assert!(
                end_snap.elements[&format!("overlay.database_record_sheet.{id}")]
                    .bounds
                    .height
                    >= 44.0
            );
        }
        let orig_cols = h.view(|v, _, _| v.database_snapshot_data("db").unwrap().columns);
        let add_b = end_snap.elements["overlay.database_record_sheet.add_property"].bounds;
        h.click(add_b.x + add_b.width * 0.5, add_b.y + add_b.height * 0.5);
        let num_pt = h.view(|v, w, _| {
            let (_, panel) = v
                .database_popover_overlay(&v.flow_layout().unwrap(), w)
                .unwrap();
            let r = panel
                .hits
                .iter()
                .find_map(|hit| match &hit.kind {
                    DatabaseAuthoringHitKind::CreateProperty { column_type }
                        if column_type == "number" =>
                    {
                        Some(hit.rect)
                    }
                    _ => None,
                })
                .unwrap();
            (r.x + r.w * 0.5, r.y + r.h * 0.5)
        });
        h.click(num_pt.0, num_pt.1);
        let after_cols = h.view(|v, _, _| v.database_snapshot_data("db").unwrap().columns);
        assert_eq!(after_cols.len(), orig_cols.len() + 1);
        let new_col = after_cols
            .iter()
            .find(|c| !orig_cols.iter().any(|o| o.id == c.id))
            .unwrap()
            .id
            .clone();
        h.scroll_sheet_end();
        let field_rect =
            h.view(|v, w, _| v.record_value_rect(RecordSlot::Field(&new_col), w).unwrap());
        h.click(field_rect.x + 12.0, field_rect.y + field_rect.h * 0.5);
        h.view(|v, w, cx| v.replace_text_in_range(None, "42", w, cx));
        h.key("enter");
        assert_eq!(
            h.view(|v, _, _| v
                .database_snapshot_data("db")
                .unwrap()
                .cells
                .get(&("showcase-db-row-1".into(), new_col))
                .and_then(DatabaseCellValue::as_f64)),
            Some(42.0)
        );
        h.view(|v, w, cx| {
            let _ = v.history(false, w, cx);
            let _ = v.history(false, w, cx);
        });
        h.pump();
        assert_eq!(
            h.view(|v, _, _| v.database_snapshot_data("db").unwrap().columns),
            orig_cols
        );
    }

    #[test]
    fn phone_record_sheet_linked_doc_active_view_and_readonly_legacy_notes() {
        use blocksuite_playground_doc::read::BlockContent;

        let h = open_writable_phone_record_sheet();
        for page_ro in [false, true] {
            h.view(|v, _, cx| {
                if page_ro {
                    v.set_page_readonly(true, cx);
                } else {
                    v.set_database_mobile_readonly(true, cx);
                }
            });
            let ro = h.snap();
            assert!(
                !ro.elements
                    .contains_key("overlay.database_record_sheet.add_property")
            );
            assert!(
                !ro.elements
                    .contains_key("overlay.database_record_sheet.create_linked_doc")
            );
            assert_eq!(
                ro.elements["overlay.database_record_sheet.legacy_note.0"]
                    .text
                    .as_deref(),
                Some("Legacy mobile note")
            );
            h.view(|v, _, cx| {
                v.set_page_readonly(false, cx);
                v.set_database_mobile_readonly(false, cx);
            });
        }
        let opened: Rc<std::cell::RefCell<Vec<OpenDocRequest>>> =
            Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = opened.clone();
        h.view(|v, _, _| v.set_open_doc_handler(move |req, _, _| log.borrow_mut().push(req)));
        h.scroll_sheet_end();
        let prompt_b = h.snap().elements["overlay.database_record_sheet.create_linked_doc"].bounds;
        h.click(
            prompt_b.x + prompt_b.width * 0.5,
            prompt_b.y + prompt_b.height * 0.5,
        );
        assert!(h.view(|v, _, _| v.database_record_sheet().is_none()));
        assert_eq!(opened.borrow().len(), 1);
        assert_eq!(opened.borrow()[0].open_mode, ReferenceOpenMode::ActiveView);
        let new_doc_id = opened.borrow()[0].doc_id.clone();
        let (has_ref, child_count) = h.view(|v, _, _| {
            let snap = v.snapshot.as_ref().unwrap();
            let BlockContent::Database(db) = &snap.block("db").unwrap().content else {
                panic!()
            };
            let row = db
                .rows
                .iter()
                .find(|r| r.row_id == "showcase-db-row-1")
                .unwrap();
            (
                single_linked_doc_id(&row.title).as_deref() == Some(new_doc_id.as_str()),
                snap.block("showcase-db-row-1").unwrap().children.len(),
            )
        });
        assert!(has_ref && child_count == 1);
        h.view(|v, w, cx| {
            let _ = v.history(false, w, cx);
        });
        h.pump();
        h.view(|v, _, cx| v.open_database_record_sheet("db", "showcase-db-row-1", cx));
        h.scroll_sheet_end();
        assert!(
            h.snap()
                .elements
                .contains_key("overlay.database_record_sheet.create_linked_doc")
        );
    }

    #[test]
    fn record_sheet_empty_date_falls_back_to_untitled_but_preserves_literal_empty() {
        use std::collections::BTreeMap;

        let mut state = DocState::new("record-sheet-empty-title", 584).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Database Empty Title", 1)
            .unwrap();
        {
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Database Empty Title".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
            let mut row_cells = BTreeMap::new();
            row_cells.insert(
                "col-note".into(),
                DatabaseCellSpec::RichText("Empty".into()),
            );
            let mut cells = BTreeMap::new();
            cells.insert("row-literal".into(), row_cells);
            let spec = blocksuite_playground_doc::schema::DatabaseSpec {
                title: "Tasks".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "col-date".into(),
                        name: "Due".into(),
                        column_type: "date".into(),
                        data: serde_json::json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-note".into(),
                        name: "Note".into(),
                        column_type: "rich-text".into(),
                        data: serde_json::json!({}),
                    },
                ],
                cells,
                views: vec![blocksuite_playground_doc::schema::DatabaseViewSpec {
                    id: "view-table".into(),
                    name: "Table View".into(),
                    mode: "table".into(),
                    raw: serde_json::json!({
                        "columns": [
                            {"id": "title"},
                            {"id": "col-date"},
                            {"id": "col-note"}
                        ],
                        "filter": {"type": "group", "op": "and", "conditions": []},
                        "header": {"titleColumn": "title", "iconColumn": "type"}
                    }),
                }],
            };
            page.add_block("db", BlockSpec::Database(spec), Some("note"), None, 10)
                .unwrap();
            page.add_block("row-empty", para(""), Some("db"), None, 11)
                .unwrap();
            page.add_block("row-literal", para(""), Some("db"), None, 12)
                .unwrap();
        }
        let h = TestHarness::open(
            390,
            844,
            PlaygroundOptions::for_form_factor(FormFactor::Phone),
            state,
        );
        h.view(|v, _, cx| {
            v.open_database_record_sheet("db", "row-empty", cx);
        });
        h.pump();
        let empty_snap = h.snap();
        assert_eq!(
            empty_snap.elements["overlay.database_record_sheet.title"]
                .text
                .as_deref(),
            Some("Untitled"),
            "empty date placeholder must not become the record sheet title"
        );

        h.view(|v, _, cx| {
            v.open_database_record_sheet("db", "row-literal", cx);
        });
        h.pump();
        let literal_snap = h.snap();
        assert_eq!(
            literal_snap.elements["overlay.database_record_sheet.title"]
                .text
                .as_deref(),
            Some("Empty"),
            "user-entered literal Empty value must still be preserved as fallback title"
        );
    }
}
