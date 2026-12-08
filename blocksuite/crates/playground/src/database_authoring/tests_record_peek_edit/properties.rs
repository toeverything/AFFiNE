use super::*;

#[test]
fn record_select_option_menu_preserves_cell_and_chip_removal_preserves_schema() {
    use DatabaseAuthoringHitKind as Hit;
    let f = Fixture::open();
    f.click(f.capsule, 1);
    let point_for = |pred: fn(&Hit) -> bool| {
        f.update(|v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, panel) = v.database_popover_overlay(&layout, w).unwrap();
            let hit = panel.hits.iter().find(|h| pred(&h.kind)).unwrap();
            point(
                px(hit.rect.x + hit.rect.w * 0.5),
                px(hit.rect.y + hit.rect.h * 0.5),
            )
        })
    };
    let field = f.update(|v, w, _| {
        v.record_value_rect(RecordSlot::Field("c-status"), w)
            .unwrap()
    });
    f.click(point(px(field.x + 20.0), px(field.y + field.h * 0.5)), 1);
    let options = || {
        f.update(|v, _, _| {
            v.database_snapshot_data(&f.db_id)
                .unwrap()
                .columns
                .into_iter()
                .find(|c| c.id == "c-status")
                .unwrap()
                .select_options()
        })
    };
    let selected = || {
        f.update(|v, _, _| {
            v.database_snapshot_data(&f.db_id)
                .unwrap()
                .cells
                .get(&("r1".into(), "c-status".into()))
                .map(DatabaseCellValue::as_string_list)
                .unwrap_or_default()
        })
    };
    let original = options();
    let menu = point_for(|k| matches!(k,Hit::SelectOptionMenu{option_id} if option_id=="opt-todo"));
    f.click(menu, 1);
    f.update(|v, w, _| {
        let (_, panel) = v
            .database_popover_overlay(&v.flow_layout().unwrap(), w)
            .unwrap();
        assert_eq!(
            panel
                .hits
                .iter()
                .filter(|h| matches!(h.kind, Hit::SelectSaveOption { color: Some(_) }))
                .count(),
            11
        );
    });
    f.key("escape");
    assert!(f.sheet_open());
    assert!(f.update(|v, _, _| {
        v.flow
            .database_state
            .state_for(&f.db_id)
            .authoring
            .option_menu
            .is_none()
    }));
    f.key("escape");
    assert!(f.sheet_open());
    assert!(f.snapshot_bounds("overlay.database_popover").is_none());
    f.click(point(px(field.x + 20.0), px(field.y + field.h * 0.5)), 1);
    f.click(menu, 1);
    f.update(|v, w, cx| v.replace_text_in_range(Some(0..4), "Ready", w, cx));
    f.click(
        point_for(|k| matches!(k, Hit::SelectSaveOption { color: Some(c) } if c.contains("green"))),
        1,
    );
    assert_eq!(options()[0].value, "Ready");
    assert_ne!(options()[0].color, original[0].color);
    assert_eq!(selected(), ["opt-todo"]);
    f.undo_once();
    assert_eq!(options(), original);
    f.click(
        point_for(|k| matches!(k,Hit::SelectToggleOption{option_id,..} if option_id=="opt-todo")),
        1,
    );
    assert!(selected().is_empty());
    assert_eq!(options(), original);
    f.undo_once();
    assert_eq!(selected(), ["opt-todo"]);
}

#[test]
fn toolbar_field_lists_reach_the_last_column_by_wheel() {
    use DatabaseAuthoringHitKind as Hit;
    let f = Fixture::open();
    f.update(|v, _, cx| {
        let page = v.state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        for i in 0..16 {
            page.add_database_column(
                &f.db_id,
                None,
                DatabaseColumnSpec {
                    id: format!("extra-{i}"),
                    column_type: "number".into(),
                    name: format!("Extra {i}"),
                    data: json!({}),
                },
                None,
                100 + i,
            )
            .unwrap();
        }
        v.refresh_document();
        v.set_database_active_view(&f.db_id, "v-table", cx);
    });
    for (idx, button) in [
        Hit::ToolbarToggleSort,
        Hit::ToolbarToggleGroupBy,
        Hit::ToolbarProperties,
    ]
    .into_iter()
    .enumerate()
    {
        let click = |kind: &Hit| {
            let pt = f.update(|v, w, _| {
                if let Some((_, overlay)) = v.database_popover_overlay(&v.flow_layout().unwrap(), w)
                    && let Some(hit) = overlay.hits.iter().find(|hit| &hit.kind == kind)
                {
                    return point(
                        px(hit.rect.x + hit.rect.w * 0.5),
                        px(hit.rect.y + hit.rect.h * 0.5),
                    );
                }
                let (x, y) = v
                    .database_authoring_hit_screen_center(&f.db_id, w, |k| k == kind)
                    .unwrap();
                point(px(x), px(y))
            });
            f.click(pt, 1);
        };
        if idx != 0 {
            click(&Hit::View(
                blocksuite_editor::database::DatabaseViewAction::ToggleViewOptions,
            ));
        }
        click(&button);
        let panel = || {
            f.update(|v, w, _| {
                v.database_popover_overlay(&v.flow_layout().unwrap(), w)
                    .unwrap()
                    .1
            })
        };
        let has_last = |h: &Hit| match h {
            Hit::ToolbarAddOrFlipSort { column_id } if idx == 0 => column_id == "extra-15",
            Hit::ToolbarSetGroupBy {
                column_id: Some(column_id),
            } if idx == 1 => column_id == "extra-15",
            Hit::SetColumnHidden { column_id, .. } if idx == 2 => column_id == "extra-15",
            _ => false,
        };
        let before = panel();
        assert!(!before.hits.iter().any(|h| has_last(&h.kind)));
        f.headless
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: point(px(before.bounds.x + 20.0), px(before.bounds.y + 40.0)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(-1000.0))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
        f.tick();
        assert!(panel().hits.iter().any(|h| has_last(&h.kind)), "{button:?}");
        f.key("escape");
    }
}

#[test]
fn record_progress_drag_previews_without_writes_until_release() {
    let f = Fixture::open();
    f.update(|v, _, cx| {
        let page = v.state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.add_database_column(
            &f.db_id,
            None,
            DatabaseColumnSpec {
                id: "progress".into(),
                column_type: "progress".into(),
                name: "Progress".into(),
                data: json!({}),
            },
            None,
            100,
        )
        .unwrap();
        page.stop_capturing().unwrap();
        v.refresh_document();
        cx.notify();
    });
    f.click(f.capsule, 1);
    let rect = f.update(|v, w, _| {
        v.record_value_rect(RecordSlot::Field("progress"), w)
            .unwrap()
    });
    let pos = |fraction: f32| {
        point(
            px(rect.x + (rect.w - 46.0) * fraction),
            px(rect.y + rect.h * 0.5),
        )
    };
    let sv = f.state_vector();
    f.headless
        .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: pos(0.2),
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
    f.tick();
    f.headless
        .dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: pos(0.8),
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        }));
    f.tick();
    assert_eq!(f.state_vector(), sv);
    let preview = f.update(|v, _, _| {
        v.flow
            .database_state
            .state_for(&f.db_id)
            .authoring
            .progress_preview
            .unwrap()
            .value
    });
    assert_eq!(preview, 80);
    f.headless
        .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: pos(0.8),
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
    f.tick();
    let value = || {
        f.update(|v, _, _| {
            v.database_snapshot_data(&f.db_id)
                .unwrap()
                .cells
                .get(&("r1".into(), "progress".into()))
                .and_then(DatabaseCellValue::as_i64)
        })
    };
    assert_eq!(value(), Some(preview));
    f.undo_once();
    assert_eq!(value(), None);
}

#[test]
fn scrolled_table_hits_stop_at_the_frozen_title_boundary() {
    let f = Fixture::open();
    f.update(|v, _, cx| v.set_database_active_view(&f.db_id, "v-table", cx));
    f.update(|v, _, cx| v.scroll_database_x(&f.db_id, 160.0, cx));
    for (inset, expected) in [(-110.0, "title"), (12.0, "c-status")] {
        let target=f.update(|v,w,_|{
            let layout=v.flow_layout().unwrap();
            let scroll=layout.block(&f.db_id).unwrap().body.code_scroll.unwrap();
            assert!(v.overlays.code_scroll_x_for(&f.db_id,scroll)>60.0);
            let cell=v.database_authoring_hits(&f.db_id).iter().find(|h|matches!(&h.kind,DatabaseAuthoringHitKind::EditCell {row_id,column_id,..} if row_id=="r1" && column_id=="title")).unwrap();
            assert!(!cell.scrolls_x);
            let rect=v.database_local_rect_to_screen(&f.db_id,cell.rect,false,w).unwrap();
            point(px(rect.x+scroll.area.x-cell.rect.x+inset),px(rect.y+rect.h*0.5))
        });
        f.click(target, 1);
        assert_eq!(
            f.update(|v, _, _| v
                .flow
                .database_state
                .state_for(&f.db_id)
                .authoring
                .active_cell
                .unwrap()
                .column_id),
            expected
        );
        f.key("escape");
    }
}

#[test]
fn record_add_property_creates_the_chosen_type_in_one_undo_step() {
    let f = Fixture::open();
    f.click(f.capsule, 1);
    let before = f.state_vector();
    let columns = || f.update(|v, _, _| v.database_snapshot_data(&f.db_id).unwrap().columns);
    let original = columns();
    for commit in [false, true] {
        let add = f
            .snapshot_bounds("overlay.database_record_sheet.add_property")
            .unwrap();
        f.click(add.center(), 1);
        let number = f.update(|v, w, _| {
            let (_, panel) = v
                .database_popover_overlay(&v.flow_layout().unwrap(), w)
                .unwrap();
            let types: Vec<_> = panel
                .hits
                .iter()
                .filter_map(|h| match &h.kind {
                    DatabaseAuthoringHitKind::CreateProperty { column_type } => {
                        Some((column_type.as_str(), h.rect))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(types.len(), 8);
            let rect = types.iter().find(|(kind, _)| *kind == "number").unwrap().1;
            point(px(rect.x + 12.0), px(rect.y + rect.h * 0.5))
        });
        assert_eq!(f.state_vector(), before);
        if commit {
            f.click(number, 1);
            let now = columns();
            assert_eq!(now.len(), original.len() + 1);
            assert!(
                now.iter().any(
                    |c| c.column_type == "number" && !original.iter().any(|old| old.id == c.id)
                )
            );
            f.undo_once();
            assert_eq!(columns(), original);
        } else {
            f.key("escape");
            assert!(f.snapshot_bounds("overlay.database_popover").is_none());
        }
        assert!(f.sheet_open());
    }
}

#[test]
fn record_date_field_opens_the_month_picker_above_the_peek_and_writes_a_pick() {
    use DatabaseAuthoringHitKind as Hit;
    use blocksuite_editor::database::DatabaseViewAction;
    let f = Fixture::open();
    f.click(f.capsule, 1);
    assert!(f.sheet_open());
    let due = || {
        f.update(|v, _, _| {
            v.database_snapshot_data(&f.db_id)
                .unwrap()
                .cells
                .get(&("r1".into(), "c-due".into()))
                .and_then(DatabaseCellValue::as_i64)
        })
    };
    let original = due().expect("r1 has a due date");
    let open_picker = || {
        let field = f.update(|v, w, _| v.record_value_rect(RecordSlot::Field("c-due"), w).unwrap());
        f.click(point(px(field.x + 20.0), px(field.y + field.h * 0.5)), 1);
    };
    // (day index, screen point) of the picker's day cells; empty when no picker is shown.
    let days = || {
        f.update(|v, w, _| {
            let Some((_, panel)) = v.database_popover_overlay(&v.flow_layout().unwrap(), w) else {
                return Vec::new();
            };
            panel
                .hits
                .iter()
                .filter_map(|h| match h.kind {
                    Hit::View(DatabaseViewAction::DatePickerPick { day_index }) => Some((
                        day_index,
                        point(px(h.rect.x + h.rect.w * 0.5), px(h.rect.y + h.rect.h * 0.5)),
                    )),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };

    let shown_date = |timestamp| {
        f.update(|v, w, _| {
            assert!(v.database_input.is_none());
            let date = blocksuite_editor::database::format_database_date(
                timestamp,
                v.utc_offset_resolver()(timestamp),
            );
            w.frame_snapshot().elements.values().any(|el| {
                el.id.starts_with("overlay.database_record_sheet.field.")
                    && el.text.as_deref() == Some(&date)
            })
        })
    };
    assert!(shown_date(original));
    // A press on the Date value opens the month grid above the peek.
    open_picker();
    assert!(shown_date(original));
    let grid = days();
    assert_eq!(grid.len(), 42, "a 7 × 6 day grid");
    let peek = f.snapshot_bounds("overlay.database_record_sheet").unwrap();
    let popover = f
        .snapshot_bounds("overlay.database_popover")
        .expect("the picker paints above the peek");
    assert!(popover.origin.y >= peek.origin.y);

    // 2. A pick writes the day and leaves the peek open; one undo restores the date.
    let (day, at) = grid[grid.len() - 1];
    f.click(at, 1);
    let picked = due().unwrap();
    let local_day = f.update(|v, _, _| {
        blocksuite_editor::database::local_day_index(picked, &v.utc_offset_resolver())
    });
    assert_eq!(local_day, day);
    assert!(f.sheet_open());
    assert!(days().is_empty(), "a pick closes the picker");
    assert!(
        shown_date(picked),
        "the new date is visible as soon as the picker closes"
    );
    let state_vector = || f.update(|v, _, _| v.page().unwrap().encode_state_vector_v1().unwrap());
    let after_pick = state_vector();
    open_picker();
    assert!(shown_date(picked));
    f.key("escape");
    assert!(days().is_empty());
    assert!(f.sheet_open());
    assert!(shown_date(picked));
    assert_eq!(state_vector(), after_pick);
    f.undo_once();
    assert_eq!(due(), Some(original));

    // 3. A press outside the picker closes only the picker.
    open_picker();
    assert!(!days().is_empty());
    f.click(point(px(6.0), px(814.0)), 1);
    assert!(days().is_empty());
    assert!(f.sheet_open(), "the peek stays open");
    assert_eq!(due(), Some(original));
    assert!(shown_date(original));
}
