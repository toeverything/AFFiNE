//! End-to-end verification tests for:
//! - Desktop Slash commands (`Callout`, `InlineEquation`, `Align`, `Bookmark`, `Embed`,
//!   `Today`/`Now`, `Database` 3 views, Page-mode `Frame` & `Mind Map`, `MoveUp`/`MoveDown`/
//!   `Duplicate` single-step Undo), `Other Headings ▸` + flat filter, `800ms` preview timer
//!   wakeup, `EdgelessText` `disableWhen`, and `Ctrl+N`/`Ctrl+P`.
//! - `@` / `[[` / `【【` linked-doc menu: >10 docs scroll, `@today`/`@tomorrow`/`@yesterday`
//!   Journal subtitles + impossible-date rejection (`2026-02-31`), `New` Page/Edgeless group,
//!   `.input-mask`, and long-title `…` ellipsis.
//! - `affine:table`: in-cell `@`/`[[`/`【【` trigger -> inline reference chip, insert row above /
//!   column left, real mouse-drag column width resize (0 CRDT writes on drag, 1 Undo on drop,
//!   `Escape` cancel), and real mouse click on `Row ···` / `Col ···` axis menus with `Escape`
//!   and outside-click dismissal.

#[cfg(test)]
mod tests {
    use std::{rc::Rc, time::Duration};

    use blocksuite_editor::{
        database::{DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseViewAction},
        directory::{EditorDocId, EditorDocMode, EditorDocSummary, InMemoryDocDirectory},
        overlays::{
            ActiveSelection, OverlayEvent, SLASH_MENU_MAX_HEIGHT, SLASH_PREVIEW_DELAY_MS,
            SlashContext, SlashEntry, filter_slash_items_in_context, linked_doc_journal_entries,
            slash_entries_in_context,
        },
    };
    use blocksuite_playground_doc::{
        read::{BlockContent, DatabaseViewMode, TextAlign},
        schema::{BlockSpec, ListType, ParagraphType},
        session::PageDocSession,
    };
    use ui::{
        AppContext, Bounds, EntityInputHandler, KeyDownEvent, Keystroke, Modifiers, MouseButton,
        MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, TouchEvent, TouchId,
        TouchPhase, WindowBounds, WindowOptions, point, px, size,
    };
    use y_octo::{TextDeltaOp, TextInsert};

    use crate::{
        PlaygroundTheme, PlaygroundView,
        overlays::tests::{Session, element, open},
        room_client::DocState,
    };

    fn maybe_save_evidence(
        app: &ui::ApplicationHandle,
        win: ui::WindowHandle<PlaygroundView>,
        snap: &ui::FrameSnapshot,
        filename: &str,
    ) {
        let violations = ui::audit_frame_snapshot(snap);
        assert!(
            violations.is_empty(),
            "audit_frame_snapshot violations in {filename}: {violations:#?}"
        );
        let Ok(dir) = std::env::var("SLASH_TABLE_EVIDENCE_DIR") else {
            return;
        };
        let path = std::path::Path::new(&dir).join(filename);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let img = app
            .update(|cx| {
                win.update(cx, |_, window, _| window.render_to_image())
                    .unwrap()
            })
            .expect("render evidence image");
        img.save(&path)
            .unwrap_or_else(|e| panic!("save {}: {e}", path.display()));
    }

    fn key_with_mods(key: &str, control: bool, shift: bool) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                key: key.to_string(),
                modifiers: Modifiers {
                    control,
                    shift,
                    ..Default::default()
                },
                ..Default::default()
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    fn mouse_down(x: f32, y: f32) -> PlatformInput {
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        })
    }

    fn mouse_move(x: f32, y: f32, pressed: bool) -> PlatformInput {
        PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x), px(y)),
            pressed_button: pressed.then_some(MouseButton::Left),
            modifiers: Modifiers::default(),
        })
    }

    fn mouse_up(x: f32, y: f32) -> PlatformInput {
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: Modifiers::default(),
            click_count: 1,
        })
    }

    #[test]
    fn slash_full_commands_preview_timer_disable_when_and_single_step_undo() {
        // 1. Context `disableWhen` + Database group order + Web 0.27.5 descriptions.
        let edgeless_text_ctx = SlashContext {
            in_edgeless_text: true,
            in_edgeless_canvas: true,
            ..SlashContext::default()
        };
        let items_in_et = filter_slash_items_in_context("", true, true, true, edgeless_text_ctx);
        for forbidden in [
            "quote",
            "divider",
            "callout",
            "table",
            "database",
            "database_kanban",
            "database_calendar",
        ] {
            assert!(
                !items_in_et.iter().any(|i| i.id == forbidden),
                "EdgelessText must filter out `{forbidden}`"
            );
        }

        // Frame and Mind Map are enabled in Page mode as well as Edgeless.
        let page_ctx = SlashContext::default();
        let items_in_page = filter_slash_items_in_context("", true, true, true, page_ctx.clone());
        assert!(items_in_page.iter().any(|i| i.id == "edgeless_frame"));
        assert!(items_in_page.iter().any(|i| i.id == "edgeless_mindmap"));

        // Database group order matches Web 0.27.5: Table View, Calendar View, Kanban View.
        let db_ids: Vec<&str> = items_in_page
            .iter()
            .filter(|i| i.group == "Database")
            .map(|i| i.id)
            .collect();
        assert_eq!(
            db_ids,
            vec!["database", "database_calendar", "database_kanban"]
        );

        // Verify aligned Web 0.27.5 item descriptions.
        for (id, expected_desc) in [
            ("callout", "Let your words stand out."),
            ("action_move_up", "Shift this line up."),
            ("action_move_down", "Shift this line down."),
            ("action_copy", "Copy this line to clipboard."),
            ("action_duplicate", "Create a duplicate of this line."),
            ("action_delete", "Remove this line permanently."),
            ("edgeless_frame", "Insert a blank frame"),
            ("edgeless_mindmap", "Insert a mind map"),
        ] {
            let item = items_in_page.iter().find(|i| i.id == id).unwrap();
            assert_eq!(
                item.description
                    .unwrap_or_else(|| panic!("missing description for {id}"))
                    .t(blocksuite_editor::i18n::Locale::En),
                expected_desc,
                "description mismatch for {id}"
            );
        }

        // 2. Unfiltered desktop Slash collapses H4–H6 into `Other Headings ▸`, and `/h4` penetrates.
        let top_entries = slash_entries_in_context("", true, true, true, page_ctx.clone());
        assert!(top_entries.iter().any(|e| e.id() == "other_headings"));
        assert!(!top_entries.iter().any(|e| e.id() == "h4"));
        let filtered_h4 = slash_entries_in_context("h4", true, true, true, page_ctx);
        assert!(filtered_h4.iter().any(|e| e.id() == "h4"));

        // 3. Real session: maxHeight <= 390, Ctrl+N/P, 800ms one-shot timer wakeup, commands.
        let session = open(1280, 900, PlaygroundTheme::Light);
        let block = "showcase-intro";
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    // 2026-03-09 12:00:00 UTC
                    v.set_calendar_clock(Some(Rc::new(|| (1_773_057_600_000, 0))));
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            block, 0,
        ))));
        session.overlay(OverlayEvent::OpenSlashMenu {
            block_id: block.into(),
            utf16_offset: 0,
        });
        let open_frame = session.settle();
        let menu_bounds = element(&open_frame, "overlay.slash_menu").bounds;
        assert!(
            menu_bounds.height <= SLASH_MENU_MAX_HEIGHT + 1.0,
            "Slash menu height {} exceeds 390px cap",
            menu_bounds.height
        );
        assert!(
            !open_frame
                .elements
                .contains_key("overlay.slash_menu.preview"),
            "preview card must not appear before 800ms"
        );
        maybe_save_evidence(
            &session.app,
            session.window,
            &open_frame,
            "01-slash-first-screen-after.png",
        );

        // Ctrl+N moves selection down to index 1 (Heading 1).
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    assert!(v.overlay_key_down(&key_with_mods("n", true, false), w, cx));
                })
                .unwrap();
        });
        let after_ctrl_n = session.frame();
        assert!(element(&after_ctrl_n, "overlay.slash_menu.item.h1").focused);

        // Advance deterministic scheduler clock by 800ms and pump the scheduled timer (no extra mouse move!).
        session
            .platform
            .advance_clock(Duration::from_millis(SLASH_PREVIEW_DELAY_MS as u64 + 10));
        session.platform.run_until_parked();
        let preview_frame = session.frame();
        assert!(
            preview_frame
                .elements
                .contains_key("overlay.slash_menu.preview"),
            "800ms one-shot timer wakeup must display the Slash preview card automatically"
        );
        maybe_save_evidence(
            &session.app,
            session.window,
            &preview_frame,
            "02-slash-preview-800ms-after.png",
        );

        // Ctrl+P moves back to index 0 (Text) and resets the 800ms timer.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    assert!(v.overlay_key_down(&key_with_mods("p", true, false), w, cx));
                })
                .unwrap();
        });
        let after_ctrl_p = session.frame();
        assert!(element(&after_ctrl_p, "overlay.slash_menu.item.text").focused);
        assert!(
            !after_ctrl_p
                .elements
                .contains_key("overlay.slash_menu.preview")
        );

        // Execute Callout, Kanban Database, Calendar Database via Slash.
        for (query, expected_check) in [
            ("callout", "affine:callout"),
            ("kanban", "kanban"),
            ("calendar", "calendar"),
        ] {
            session.overlay(OverlayEvent::OpenSlashMenu {
                block_id: block.into(),
                utf16_offset: 0,
            });
            session.overlay(OverlayEvent::SetSlashQuery {
                query: query.into(),
                in_document: false,
            });
            let _ = session.frame();
            session.overlay(OverlayEvent::SlashExecute(0));
            let _ = session.frame();
            session.app.update(|cx| {
                session.window.update(cx, |v, window, cx| {
                    let snap = v.page_snapshot().unwrap();
                    let root = snap.root.as_ref().unwrap();
                    let node = root.walk().find(|n| match expected_check {
                        "affine:callout" => n.flavour == "affine:callout",
                        "kanban" => matches!(&n.content, BlockContent::Database(db) if db.views.iter().any(|vw| vw.mode == DatabaseViewMode::Kanban)),
                        "calendar" => matches!(&n.content, BlockContent::Database(db) if db.views.iter().any(|vw| vw.mode == DatabaseViewMode::Calendar && vw.date.as_ref().is_some_and(|d| d.start_column_id.is_none()))),
                        _ => false,
                    }).unwrap_or_else(|| panic!("Slash `{query}` must create `{expected_check}`"));
                    if query == "calendar" {
                        let block_id = node.id.clone();
                        let hit = DatabaseAuthoringHit {
                            rect: Default::default(),
                            kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::CreateCalendarDateColumn { end: false }),
                            scrolls_x: false,
                        };
                        assert!(v.dispatch_database_authoring_hit(&block_id, &hit, 0.0, Some(window), cx));
                        let db = v.database_data(&block_id).unwrap();
                        let start = db.views[0].date.as_ref().unwrap().start_column_id.as_deref().unwrap();
                        assert!(db.columns.iter().any(|column| column.id == start && column.column_type == "date"));
                        v.dismiss_all_database_authoring(None, cx);
                    }
                }).unwrap();
            });
        }

        // Execute `InlineEquation`, `Align Center`, `Now` (YYYY-MM-DD HH:MM), `Embed`, and `Bookmark`.
        session.overlay(OverlayEvent::OpenSlashMenu {
            block_id: block.into(),
            utf16_offset: 0,
        });
        session.overlay(OverlayEvent::SetSlashQuery {
            query: "inline equation".into(),
            in_document: false,
        });
        let _ = session.frame();
        session.overlay(OverlayEvent::SlashExecute(0));
        let _ = session.frame();
        let eq_open = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| v.overlays().equation_editor().is_some())
                .unwrap()
        });
        assert!(eq_open, "Slash `inline equation` must open equation editor");
        session.overlay(OverlayEvent::CloseEquationEditor);
        let _ = session.frame();

        session.overlay(OverlayEvent::OpenSlashMenu {
            block_id: block.into(),
            utf16_offset: 0,
        });
        session.overlay(OverlayEvent::SetSlashQuery {
            query: "align center".into(),
            in_document: false,
        });
        let _ = session.frame();
        session.overlay(OverlayEvent::SlashExecute(0));
        let _ = session.frame();
        let aligned_center = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    matches!(
                        v.page_snapshot().unwrap().block(block).unwrap().content,
                        BlockContent::Paragraph {
                            text_align: Some(TextAlign::Center),
                            ..
                        }
                    )
                })
                .unwrap()
        });
        assert!(
            aligned_center,
            "Slash `align center` must set prop:textAlign"
        );

        // Slash `now` must output YYYY-MM-DD HH:MM (with 4-digit year!).
        session.overlay(OverlayEvent::OpenSlashMenu {
            block_id: block.into(),
            utf16_offset: 0,
        });
        session.overlay(OverlayEvent::SetSlashQuery {
            query: "now".into(),
            in_document: false,
        });
        let _ = session.frame();
        session.overlay(OverlayEvent::SlashExecute(0));
        let _ = session.frame();
        let lead_text = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| v.block_text(block).unwrap_or("").to_string())
                .unwrap()
        });
        assert!(
            lead_text.contains("2026-03-09 12:00"),
            "Slash `now` must insert YYYY-MM-DD HH:MM (`2026-03-09 12:00`), got `{lead_text}`"
        );
        let cal_now_frame = session.settle();
        maybe_save_evidence(
            &session.app,
            session.window,
            &cal_now_frame,
            "07-calendar-grid-and-now-after.png",
        );

        // Slash `embed` -> URL prompt -> inserts ExternalEmbed block.
        session.overlay(OverlayEvent::OpenSlashMenu {
            block_id: block.into(),
            utf16_offset: 0,
        });
        session.overlay(OverlayEvent::SetSlashQuery {
            query: "youtube".into(),
            in_document: false,
        });
        let _ = session.frame();
        session.overlay(OverlayEvent::SlashExecute(0));
        let _ = session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    assert!(v.overlays().bookmark_prompt().is_some());
                    v.replace_text_in_range(None, "https://youtube.com/watch?v=demo123", w, cx);
                    v.dispatch_overlay(OverlayEvent::BookmarkApply, w, cx);
                })
                .unwrap();
        });
        let has_youtube = session.app.update(|cx| {
        session
            .window
            .update(cx, |v, _, _| {
                v.page_snapshot()
                    .unwrap()
                    .root
                    .as_ref()
                    .unwrap()
                    .walk()
                    .any(|n| matches!(&n.content, BlockContent::ExternalEmbed { url, .. } if url == "https://youtube.com/watch?v=demo123"))
            })
            .unwrap()
    });
        assert!(
            has_youtube,
            "Slash `youtube` must insert affine:embed-youtube"
        );

        // 4. Page-mode `/frame` x2 -> non-overlapping 1600x900 frames parented under affine:surface
        //    with distinct presentation_index and ref_flavour == "affine:frame".
        for _ in 0..2 {
            session.overlay(OverlayEvent::OpenSlashMenu {
                block_id: block.into(),
                utf16_offset: 0,
            });
            session.overlay(OverlayEvent::SetSlashQuery {
                query: "frame".into(),
                in_document: false,
            });
            let _ = session.frame();
            session.overlay(OverlayEvent::SlashExecute(0));
            let _ = session.frame();
        }
        let frames_info = session.app.update(|cx| {
        session
            .window
            .update(cx, |v, _, _| {
                let snap = v.page_snapshot().unwrap();
                let root = snap.root.as_ref().unwrap();
                let surface = root
                    .children
                    .iter()
                    .find(|c| matches!(c.content, BlockContent::Surface { .. }))
                    .expect("affine:surface must exist");
                let mut frames = Vec::new();
                for c in &surface.children {
                    if let BlockContent::Frame { xywh, .. } = &c.content {
                        let pres = c
                            .props
                            .get("prop:presentationIndex")
                            .and_then(|v| v.as_str())
                            .map(str::to_string);
                        frames.push((c.id.clone(), xywh.clone(), pres));
                    }
                }
                let frame_refs = root
                    .walk()
                    .filter(|n| matches!(&n.content, BlockContent::SurfaceRef { ref_flavour, .. } if ref_flavour == "affine:frame"))
                    .count();
                (frames, frame_refs)
            })
            .unwrap()
    });
        assert!(
            frames_info.0.len() >= 2,
            "must create 2 frames under surface"
        );
        assert!(
            frames_info.1 >= 2,
            "must create 2 affine:frame SurfaceRef blocks"
        );
        let f_last = &frames_info.0[frames_info.0.len() - 1];
        let f_prev = &frames_info.0[frames_info.0.len() - 2];
        let c_prev: [f64; 4] = serde_json::from_str(&f_prev.1).unwrap();
        let c_last: [f64; 4] = serde_json::from_str(&f_last.1).unwrap();
        assert_eq!((c_prev[2], c_prev[3]), (1600.0, 900.0));
        assert_eq!((c_last[2], c_last[3]), (1600.0, 900.0));
        assert!(
            c_last[0] >= c_prev[0] + c_prev[2],
            "consecutive /frame commands must not overlap: prev={c_prev:?}, last={c_last:?}"
        );
        assert!(
            f_last.2 > f_prev.2,
            "presentation_index must strictly increase: prev={:?}, last={:?}",
            f_prev.2,
            f_last.2
        );

        // 5. Page-mode `/mindmap`: creates real mindmap + 4 shapes + SurfaceRef(ref_flavour == "mindmap"),
        //    survives V1 save/reopen, and 1 Undo removes both mindmap elements and SurfaceRef.
        let (before_mm_elems, mm_target_id, mm_ref_flavour, encoded_v1) =
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        let before_elems: usize = v
                            .page_snapshot()
                            .unwrap()
                            .root
                            .as_ref()
                            .unwrap()
                            .walk()
                            .filter_map(|n| match &n.content {
                                BlockContent::Surface { elements, .. } => Some(elements.len()),
                                _ => None,
                            })
                            .sum();
                        v.dispatch_overlay(
                            OverlayEvent::OpenSlashMenu {
                                block_id: block.into(),
                                utf16_offset: 0,
                            },
                            w,
                            cx,
                        );
                        v.dispatch_overlay(
                            OverlayEvent::SetSlashQuery {
                                query: "mind map".into(),
                                in_document: false,
                            },
                            w,
                            cx,
                        );
                        v.dispatch_overlay(OverlayEvent::SlashExecute(0), w, cx);
                        let snap = v.page_snapshot().unwrap();
                        let (ref_id, flav) = snap
                            .root
                            .as_ref()
                            .unwrap()
                            .walk()
                            .find_map(|n| match &n.content {
                                BlockContent::SurfaceRef {
                                    reference,
                                    ref_flavour,
                                    ..
                                } if ref_flavour == "mindmap" => {
                                    Some((reference.clone(), ref_flavour.clone()))
                                }
                                _ => None,
                            })
                            .expect("mindmap SurfaceRef created");
                        let after_elems: usize = snap
                            .root
                            .as_ref()
                            .unwrap()
                            .walk()
                            .filter_map(|n| match &n.content {
                                BlockContent::Surface { elements, .. } => Some(elements.len()),
                                _ => None,
                            })
                            .sum();
                        assert_eq!(
                            after_elems,
                            before_elems + 5,
                            "mindmap must add 4 shapes + 1 mindmap element"
                        );
                        let bytes = v.page().unwrap().encode_update_v1().unwrap();
                        (before_elems, ref_id, flav, bytes)
                    })
                    .unwrap()
            });
        assert_eq!(mm_ref_flavour, "mindmap");
        let mm_frame = session.settle();
        maybe_save_evidence(
            &session.app,
            session.window,
            &mm_frame,
            "08-page-mindmap-frame-after.png",
        );
        let mut reloaded_page = PageDocSession::new("reloaded", 77).unwrap();
        reloaded_page.apply_remote_update_v1(&encoded_v1).unwrap();
        let reload_snap = reloaded_page.read_page_snapshot().unwrap();
        let reload_root = reload_snap.root.as_ref().unwrap();
        let reload_has_mm = reload_root.walk().any(|n| {
            matches!(&n.content, BlockContent::SurfaceRef { reference, ref_flavour, .. } if reference == &mm_target_id && ref_flavour == "mindmap")
        });
        assert!(
            reload_has_mm,
            "reloaded V1 doc must preserve mindmap SurfaceRef"
        );
        // Verify SurfaceRef resolves to the created SurfaceElementKind::Mindmap with non-overlapping bounds!
        let reload_surface = reload_root
            .children
            .iter()
            .find(|c| matches!(c.content, BlockContent::Surface { .. }))
            .expect("reloaded doc must contain affine:surface");
        let BlockContent::Surface {
            elements: reload_elems,
            ..
        } = &reload_surface.content
        else {
            unreachable!();
        };
        let mm_elem = reload_elems
            .iter()
            .find(|e| e.id == mm_target_id)
            .expect("SurfaceRef must resolve to created mindmap element in surface");
        let blocksuite_playground_doc::read::SurfaceElementKind::Mindmap(mm_data) = &mm_elem.kind
        else {
            panic!("resolved element must be SurfaceElementKind::Mindmap");
        };
        let mm_min_x = mm_data
            .nodes
            .keys()
            .filter_map(|cid| reload_elems.iter().find(|e| e.id == *cid))
            .filter_map(|e| e.props.get("xywh").and_then(|v| v.as_str()))
            .filter_map(|raw| serde_json::from_str::<[f64; 4]>(raw).ok())
            .map(|c| c[0])
            .fold(f64::INFINITY, f64::min);
        assert!(
            mm_min_x >= c_last[0] + c_last[2],
            "mindmap must be placed without overlapping existing frames/notes: mm_min_x={mm_min_x}, prev_frame_right={}",
            c_last[0] + c_last[2]
        );

        // 1 Undo removes both the mindmap surface elements and the SurfaceRef block.
        session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                v.history(false, w, cx).unwrap();
                let snap = v.page_snapshot().unwrap();
                let has_mm_ref = snap.root.as_ref().unwrap().walk().any(|n| {
                    matches!(&n.content, BlockContent::SurfaceRef { reference, .. } if reference == &mm_target_id)
                });
                let after_undo_elems: usize = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .walk()
                    .filter_map(|n| match &n.content {
                        BlockContent::Surface { elements, .. } => Some(elements.len()),
                        _ => None,
                    })
                    .sum();
                assert!(!has_mm_ref, "1 Undo must remove mindmap SurfaceRef");
                assert_eq!(
                    after_undo_elems, before_mm_elems,
                    "1 Undo must remove all 5 mindmap surface elements"
                );
            })
            .unwrap();
    });

        // 6. Single-step Undo for typed Slash MoveDown, MoveUp, and Duplicate.
        let (move_target, orig_text) = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let text = v.block_text(block).unwrap().to_string();
                    let end = text.encode_utf16().count() as u64;
                    v.dispatch_overlay(
                        OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                            block,
                            end as usize,
                        ))),
                        w,
                        cx,
                    );
                    v.replace_text_in_range(None, "/", w, cx);
                    v.replace_text_in_range(None, "move down", w, cx);
                    (block.to_string(), text)
                })
                .unwrap()
        });
        let _ = session.frame();
        session.key("enter");
        let _ = session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    assert_eq!(v.block_text(&move_target).unwrap(), orig_text);
                    // 1 single Undo must restore `/move down`!
                    v.history(false, w, cx).unwrap();
                    assert_eq!(
                        v.block_text(&move_target).unwrap(),
                        format!("{orig_text}/move down"),
                        "1 Undo after Slash MoveDown must restore `/move down`"
                    );
                    // Replace `/move down` with typed `/` + `duplicate` and test single-step Undo.
                    let start = orig_text.encode_utf16().count();
                    v.replace_text_in_range(Some(start..(start + "/move down".len())), "", w, cx);
                    v.replace_text_in_range(None, "/", w, cx);
                    v.replace_text_in_range(None, "duplicate", w, cx);
                })
                .unwrap();
        });
        let _ = session.frame();
        session.key("enter");
        let _ = session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    assert_eq!(v.block_text(&move_target).unwrap(), orig_text);
                    v.history(false, w, cx).unwrap();
                    assert_eq!(
                        v.block_text(&move_target).unwrap(),
                        format!("{orig_text}/duplicate"),
                        "1 Undo after Slash Duplicate must restore `/duplicate` and remove copy"
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn linked_doc_menu_dates_triggers_edgeless_create_scroll_and_ellipsis() {
        // 1. Calendar validation rejects impossible dates (`2026-02-31`, `2026-04-31`) and accepts leap day.
        assert!(linked_doc_journal_entries("2026-02-31", 1_773_057_600_000, 0).is_empty());
        assert!(linked_doc_journal_entries("2026-04-31", 1_773_057_600_000, 0).is_empty());
        assert!(linked_doc_journal_entries("2026-02-29", 1_773_057_600_000, 0).is_empty());
        let leap = linked_doc_journal_entries("2024-02-29", 1_773_057_600_000, 0);
        assert_eq!(leap.len(), 1);
        assert_eq!(leap[0].date_title, "2024-02-29");

        let session = open(1280, 900, PlaygroundTheme::Light);
        let block = "showcase-intro";
        let mut dir = InMemoryDocDirectory::new();
        for i in 0..12 {
            let title = if i == 11 {
                "Very Long Document Title That Must Truncate With Ellipsis In Menu".to_string()
            } else {
                format!("Workspace Note {i:02}")
            };
            dir.upsert(EditorDocSummary {
                id: EditorDocId(format!("doc-{i:02}")),
                title,
                mode: EditorDocMode::Page,
                updated_at_ms: 100 + i as i64,
            });
        }
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    v.set_calendar_clock(Some(Rc::new(|| (1_773_057_600_000, 0))));
                    v.set_doc_directory(Box::new(dir));
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            block, 0,
        ))));

        // 2. Test `[[` and `【【` triggers convert into `@` and open linked-doc menu.
        for pair in ["[[", "【【"] {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        for ch in pair.chars() {
                            let s = ch.to_string();
                            v.replace_text_in_range(None, &s, w, cx);
                        }
                        assert!(
                            v.overlays().linked_doc_menu().is_some(),
                            "typing `{pair}` must open linked-doc menu"
                        );
                    })
                    .unwrap();
            });
            session.key("escape");
            let _ = session.frame();
        }

        // 3. Type `@` in document -> `.input-mask`, long-title ellipsis, scrolling past 10 docs.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(None, "@", w, cx);
                })
                .unwrap();
        });
        let opened = session.settle();
        assert!(
            opened
                .elements
                .contains_key("overlay.linked_doc_menu.input_mask")
        );
        assert_eq!(
            element(&opened, "overlay.linked_doc_menu.group.recent")
                .text
                .as_deref(),
            Some("Recent"),
            "empty @ query first group must read `Recent`"
        );
        let item0_bounds = element(&opened, "overlay.linked_doc_menu.item.0").bounds;
        let item1_bounds = element(&opened, "overlay.linked_doc_menu.item.1").bounds;
        assert_eq!(
            item0_bounds.height, 30.0,
            "desktop item height must be 30 px"
        );
        assert_eq!(
            item1_bounds.y - item0_bounds.y,
            34.0,
            "desktop item vertical pitch must be 34 px"
        );
        assert!(
            opened
                .elements
                .contains_key("overlay.linked_doc_menu.date_picker"),
            "Journal group must always show Select a specific date"
        );
        assert!(
            !opened
                .elements
                .contains_key("overlay.linked_doc_menu.import"),
            "standalone playground without import handler omits Import"
        );
        assert!(
            !opened.elements.contains_key("overlay.linked_doc_menu.more"),
            "empty @ query Recent must not render N more docs"
        );
        assert!(
            !opened
                .elements
                .contains_key("overlay.linked_doc_menu.item.3"),
            "empty @ query Recent must show at most 3 docs"
        );
        let item0_text = element(&opened, "overlay.linked_doc_menu.item.0")
            .text
            .as_deref()
            .unwrap_or("")
            .to_string();
        assert!(
            item0_text.ends_with('\u{2026}'),
            "long title must truncate with ellipsis, got `{item0_text}`"
        );

        // 4. Type `Workspace` -> `Search for "Workspace"` + maxDisplay 3 (`8 more docs`),
        //    expand `8 more docs` via keyboard, scroll to `item.10`, then backspace to `@today`.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(None, "Workspace", w, cx);
                })
                .unwrap();
        });
        let ws_frame = session.frame();
        assert_eq!(
            element(&ws_frame, "overlay.linked_doc_menu.group.link_to_doc")
                .text
                .as_deref(),
            Some("Search for \"Workspace\"")
        );
        assert_eq!(
            element(&ws_frame, "overlay.linked_doc_menu.more")
                .text
                .as_deref(),
            Some("8 more docs")
        );
        for _ in 0..3 {
            session.key("down");
        }
        session.key("enter");
        let _ = session.settle();
        for _ in 0..7 {
            session.key("down");
        }
        let scrolled = session.frame();
        assert!(
            scrolled
                .elements
                .contains_key("overlay.linked_doc_menu.item.10")
        );
        assert!(element(&scrolled, "overlay.linked_doc_menu.item.10").focused);
        maybe_save_evidence(
            &session.app,
            session.window,
            &scrolled,
            "03-at-menu-scroll-mask-ellipsis-after.png",
        );

        for _ in 0.."Workspace".len() {
            session.key("backspace");
        }
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(None, "today", w, cx);
                })
                .unwrap();
        });
        let today_frame = session.frame();
        assert!(
            !today_frame
                .elements
                .contains_key("overlay.linked_doc_menu.group.link_to_doc"),
            "when no docs match `today`, the docs group header must be hidden"
        );
        let j0_text = element(&today_frame, "overlay.linked_doc_menu.journal.0")
            .text
            .as_deref()
            .unwrap_or("");
        assert_eq!(
            j0_text, "Today, Mar 9, 2026",
            "Today row must show i18nTime day format, got `{j0_text}`"
        );
        assert_eq!(
            element(&today_frame, "overlay.linked_doc_menu.create_edgeless")
                .text
                .as_deref(),
            Some("New \"today\" edgeless")
        );
        maybe_save_evidence(
            &session.app,
            session.window,
            &today_frame,
            "04-at-today-journal-new-after.png",
        );

        // Non-empty query with zero matching docs auto-focuses `CreatePage`; step once down to `CreateEdgeless`.
        assert!(element(&today_frame, "overlay.linked_doc_menu.create").focused);
        session.key("down");
        session.key("enter");
        let _ = session.settle();
        let created_edgeless = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    let req = blocksuite_editor::directory::DocQueryRequest::new("today", 20);
                    v.doc_directory()
                        .query_linked_docs(&req)
                        .unwrap()
                        .items
                        .iter()
                        .any(|m| m.doc.title == "today" && m.doc.mode == EditorDocMode::Edgeless)
                })
                .unwrap()
        });
        assert!(
            created_edgeless,
            "selecting CreateEdgeless must register an Edgeless-mode document"
        );
    }

    #[test]
    fn linked_doc_menu_parity_date_picker_journal_exclusion_and_import_handler() {
        let session = open(1280, 900, PlaygroundTheme::Light);
        let block = "showcase-intro";
        let mut dir = InMemoryDocDirectory::new();
        dir.upsert(EditorDocSummary {
            id: EditorDocId("doc-alpha".into()),
            title: "Alpha Doc".into(),
            mode: EditorDocMode::Page,
            updated_at_ms: 10,
        });
        dir.upsert(EditorDocSummary {
            id: EditorDocId("doc-journal-excluded".into()),
            title: "Journal 2026-03-09".into(),
            mode: EditorDocMode::Page,
            updated_at_ms: 20,
        });
        dir.set_doc_display(
            EditorDocId("doc-journal-excluded".into()),
            blocksuite_editor::directory::EditorDocDisplay {
                mode: EditorDocMode::Page,
                journal: Some(blocksuite_editor::directory::JournalDay::Today),
            },
        );
        let pending_import: std::rc::Rc<std::cell::RefCell<Option<crate::ImportDocCompletion>>> =
            std::rc::Rc::default();
        let slot = pending_import.clone();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    v.set_calendar_clock(Some(std::rc::Rc::new(|| (1_773_057_600_000, 0))));
                    v.set_doc_directory(Box::new(dir));
                    v.set_import_doc_handler(Some(Box::new(move |done, _, _| {
                        *slot.borrow_mut() = Some(done);
                    })));
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            block, 0,
        ))));
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| v.replace_text_in_range(None, "@", w, cx))
                .unwrap();
        });
        let opened = session.settle();
        assert!(
            !opened
                .elements
                .contains_key("overlay.linked_doc_menu.item.1")
        );
        assert!(
            opened
                .elements
                .contains_key("overlay.linked_doc_menu.import")
        );

        // Click Select a specific date -> opens calendar popover, hides @ menu; Escape leaves text intact.
        session.click(&opened, "overlay.linked_doc_menu.date_picker");
        let picker_frame = session.settle();
        assert!(
            picker_frame
                .elements
                .contains_key("overlay.linked_doc_date_picker")
        );
        assert!(
            !picker_frame
                .elements
                .contains_key("overlay.linked_doc_menu")
        );
        session.key("escape");
        let after_esc = session.settle();
        assert!(
            !after_esc
                .elements
                .contains_key("overlay.linked_doc_date_picker")
        );
        assert!(
            !after_esc
                .elements
                .contains_key("overlay.linked_doc_menu.input_mask")
        );
        let text_after_esc = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    v.page().unwrap().read_editable_text(block).unwrap().0.plain
                })
                .unwrap()
        });
        assert!(text_after_esc.starts_with('@'));

        // Re-open -> select 2026-03-15 -> inserts journal chip in 1 undo step, Undo restores `@`.
        session.overlay(OverlayEvent::OpenLinkedDocMenu {
            block_id: block.into(),
            query: String::new(),
        });
        let re_opened = session.settle();
        session.click(&re_opened, "overlay.linked_doc_menu.date_picker");
        let picker_again = session.settle();
        session.click(
            &picker_again,
            "overlay.linked_doc_date_picker.day.2026-03-15",
        );
        let picked_frame = session.settle();
        assert!(
            !picked_frame
                .elements
                .contains_key("overlay.linked_doc_date_picker")
        );
        let created_journal = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    let req = blocksuite_editor::directory::DocQueryRequest::new("2026-03-15", 5);
                    v.doc_directory()
                        .query_linked_docs(&req)
                        .unwrap()
                        .items
                        .iter()
                        .any(|m| {
                            v.doc_directory()
                                .doc_display(&m.doc.id)
                                .is_some_and(|d| d.journal.is_some())
                        })
                })
                .unwrap()
        });
        assert!(
            created_journal,
            "date picker must create/reuse a real journal doc"
        );

        // Trigger `@` -> `Import` -> completion callback inserts 2 chips without navigating away.
        session.overlay(OverlayEvent::OpenLinkedDocMenu {
            block_id: block.into(),
            query: String::new(),
        });
        let imp_frame = session.settle();
        session.click(&imp_frame, "overlay.linked_doc_menu.import");
        let _ = session.settle();
        let cb = pending_import
            .borrow_mut()
            .take()
            .expect("import handler called");
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let imp_docs = vec![
                        EditorDocSummary {
                            id: EditorDocId("imp-1".into()),
                            title: "Imported One".into(),
                            mode: EditorDocMode::Page,
                            updated_at_ms: 30,
                        },
                        EditorDocSummary {
                            id: EditorDocId("imp-2".into()),
                            title: "Imported Two".into(),
                            mode: EditorDocMode::Page,
                            updated_at_ms: 31,
                        },
                    ];
                    for d in &imp_docs {
                        let _ = v
                            .doc_directory_mut()
                            .create_linked_doc(&d.title, d.mode, None);
                    }
                    w.defer(cx, move |w, cx| cb(imp_docs, w, cx));
                })
                .unwrap();
        });
        let _ = session.settle();
        let ref_count = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    let snapshot = v.page().unwrap().read_page_snapshot().unwrap();
                    blocksuite_playground_doc::refs::extract_outbound_doc_refs(&snapshot)
                        .into_iter()
                        .filter(|e| {
                            e.source_block_id == block
                                && e.kind
                                    == blocksuite_playground_doc::refs::OutboundRefKind::InlineMention
                        })
                        .count()
                })
                .unwrap()
        });
        assert!(
            ref_count >= 3,
            "expected journal + 2 imported reference chips, got {ref_count}"
        );
    }

    #[test]
    fn linked_doc_date_picker_guards_text_input_outside_touch_and_peer_trigger_edits() {
        let session = open(1280, 900, PlaygroundTheme::Light);
        let block = "showcase-intro";
        let open_picker = |session: &Session| {
            session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                block, 0,
            ))));
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.replace_text_in_range(None, "@", w, cx);
                    })
                    .unwrap();
            });
            let opened = session.settle();
            session.click(&opened, "overlay.linked_doc_menu.date_picker");
            let frame = session.settle();
            assert!(
                frame
                    .elements
                    .contains_key("overlay.linked_doc_date_picker")
            );
            frame
        };

        // 1. While date picker is open, text input / paste are blocked from mutating the body.
        let _ = open_picker(&session);
        let text_before = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    v.page().unwrap().read_editable_text(block).unwrap().0.plain
                })
                .unwrap()
        });
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    assert!(v.has_non_text_modal_open());
                    v.replace_text_in_range(None, "leak", w, cx);
                    v.paste(ui::ClipboardItem::new_string("pasted".into()), w, cx);
                })
                .unwrap();
        });
        let text_after = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    v.page().unwrap().read_editable_text(block).unwrap().0.plain
                })
                .unwrap()
        });
        assert_eq!(text_after, text_before);

        // 2. TouchGesture::Tap outside the date picker rect closes it and clears the trigger.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |_, w, _| w.set_touch_gestures_enabled(true))
                .unwrap();
        });
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            session
                .headless
                .dispatch_input(PlatformInput::Touch(TouchEvent {
                    id: TouchId(1),
                    phase,
                    position: point(px(2.0), px(2.0)),
                    predicted_position: None,
                    force: None,
                    timestamp_ms: None,
                }));
            session.platform.run_until_parked();
        }
        let after_tap = session.settle();
        assert!(
            !after_tap
                .elements
                .contains_key("overlay.linked_doc_date_picker")
        );

        // 3. Peer insert before `@` shifts picker utf16_offset; peer deletion closes the picker.
        let _ = open_picker(&session);
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| {
                    let prev_off = v.overlays.linked_doc_date_picker().unwrap().utf16_offset;
                    let base_v1 = v.page().unwrap().encode_update_v1().unwrap();
                    let mut peer = PageDocSession::new("showcase", 202).unwrap();
                    peer.apply_remote_update_v1(&base_v1).unwrap();
                    let sv0 = peer.encode_state_vector_v1().unwrap();
                    peer.apply_text_delta(
                        block,
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: prev_off as u64,
                                format: None,
                            },
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text("abc".into()),
                                format: None,
                            },
                        ],
                        100,
                    )
                    .unwrap();
                    let diff1 = peer.encode_diff_v1(&sv0).unwrap();
                    v.page_mut()
                        .unwrap()
                        .apply_remote_update_v1(&diff1)
                        .unwrap();
                    v.refresh_document();
                    v.resolve_remote_selection(cx);
                    assert_eq!(
                        v.overlays.linked_doc_date_picker().unwrap().utf16_offset,
                        prev_off + 3
                    );

                    let sv1 = peer.encode_state_vector_v1().unwrap();
                    peer.apply_text_delta(
                        block,
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: (prev_off + 3) as u64,
                                format: None,
                            },
                            TextDeltaOp::Delete { delete: 1 },
                        ],
                        101,
                    )
                    .unwrap();
                    let diff2 = peer.encode_diff_v1(&sv1).unwrap();
                    v.page_mut()
                        .unwrap()
                        .apply_remote_update_v1(&diff2)
                        .unwrap();
                    v.refresh_document();
                    v.resolve_remote_selection(cx);
                    assert!(v.overlays.linked_doc_date_picker().is_none());
                    assert!(v.editor.linked_doc_trigger.is_none());
                })
                .unwrap();
        });
    }

    #[test]
    fn at_zero_hit_non_empty_query_focuses_create_page_and_enter_creates_page() {
        let session = open(1280, 900, PlaygroundTheme::Light);
        let block = "showcase-intro";
        let mut dir = InMemoryDocDirectory::new();
        dir.upsert(EditorDocSummary {
            id: EditorDocId("doc-other".into()),
            title: "Existing Document".into(),
            mode: EditorDocMode::Page,
            updated_at_ms: 10,
        });
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    v.set_calendar_clock(Some(Rc::new(|| (1_773_057_600_000, 0))));
                    v.set_doc_directory(Box::new(dir));
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            block, 0,
        ))));
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(None, "@", w, cx);
                    v.replace_text_in_range(None, "Nope", w, cx);
                })
                .unwrap();
        });
        let menu_frame = session.settle();
        assert!(
            element(&menu_frame, "overlay.linked_doc_menu.create").focused,
            "@Nope with zero doc hits must default-focus CreatePage rather than DatePicker"
        );
        session.key("enter");
        let _ = session.settle();
        let created_page = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    let req = blocksuite_editor::directory::DocQueryRequest::new("Nope", 10);
                    v.doc_directory()
                        .query_linked_docs(&req)
                        .unwrap()
                        .items
                        .iter()
                        .any(|m| m.doc.title == "Nope" && m.doc.mode == EditorDocMode::Page)
                })
                .unwrap()
        });
        assert!(created_page, "@Nope + Enter must create Page `Nope`");
    }

    #[test]
    fn at_import_callback_guards_stale_generation_and_deleted_trigger() {
        // Guard A: switching documents while import dialog is open drops stale chip insertion.
        let session = open(1280, 900, PlaygroundTheme::Light);
        let block = "showcase-intro";
        let pending: std::rc::Rc<std::cell::RefCell<Option<crate::ImportDocCompletion>>> =
            std::rc::Rc::default();
        let slot = pending.clone();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    v.set_import_doc_handler(Some(Box::new(move |done, _, _| {
                        *slot.borrow_mut() = Some(done);
                    })));
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            block, 0,
        ))));
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| v.replace_text_in_range(None, "@", w, cx))
                .unwrap();
        });
        let menu_frame = session.settle();
        session.click(&menu_frame, "overlay.linked_doc_menu.import");
        let _ = session.settle();
        let cb = pending.borrow_mut().take().expect("import handler invoked");

        // Switch document (`page_generation` changes), with a matching block ID `showcase-intro`.
        let mut next_doc = DocState::new("switched-doc", 99).unwrap();
        next_doc
            .workspace
            .create_page("switched-doc", "Switched", 1)
            .unwrap();
        let page = next_doc.workspace.ensure_page("switched-doc").unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page { title: "S".into() },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            block,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "New page body".into(),
            },
            Some("p-root"),
            None,
            2,
        )
        .unwrap();

        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.set_document(next_doc, cx);
                    let imp = vec![EditorDocSummary {
                        id: EditorDocId("stale-imp".into()),
                        title: "Stale Import".into(),
                        mode: EditorDocMode::Page,
                        updated_at_ms: 10,
                    }];
                    w.defer(cx, move |w, cx| cb(imp, w, cx));
                })
                .unwrap();
        });
        let _ = session.settle();
        let stale_refs = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    let snap = v.page().unwrap().read_page_snapshot().unwrap();
                    blocksuite_playground_doc::refs::extract_outbound_doc_refs(&snap).len()
                })
                .unwrap()
        });
        assert_eq!(
            stale_refs, 0,
            "switched document must receive 0 stale chips"
        );

        // Guard B: `@query` deleted while import is open keeps imported doc without inserting at stale offset.
        let session = open(1280, 900, PlaygroundTheme::Light);
        let pending2: std::rc::Rc<std::cell::RefCell<Option<crate::ImportDocCompletion>>> =
            std::rc::Rc::default();
        let slot2 = pending2.clone();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    v.set_import_doc_handler(Some(Box::new(move |done, _, _| {
                        *slot2.borrow_mut() = Some(done);
                    })));
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            block, 0,
        ))));
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(None, "@", w, cx);
                    v.replace_text_in_range(None, "sync", w, cx);
                })
                .unwrap();
        });
        let menu_frame2 = session.settle();
        session.click(&menu_frame2, "overlay.linked_doc_menu.import");
        let _ = session.settle();
        let cb2 = pending2
            .borrow_mut()
            .take()
            .expect("import handler invoked");
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    // Delete the typed `@sync` range while waiting on the dialog.
                    v.dispatch_overlay(
                        OverlayEvent::SetSelection(Some(ActiveSelection {
                            block_id: block.into(),
                            start_utf16: 0,
                            end_utf16: 5,
                        })),
                        w,
                        cx,
                    );
                    v.replace_text_in_range(None, "", w, cx);
                    assert!(
                        !v.page()
                            .unwrap()
                            .read_editable_text(block)
                            .unwrap()
                            .0
                            .plain
                            .contains("@sync")
                    );
                    let imp = vec![EditorDocSummary {
                        id: EditorDocId("kept-imp".into()),
                        title: "Kept Import".into(),
                        mode: EditorDocMode::Page,
                        updated_at_ms: 11,
                    }];
                    let _ = v.doc_directory_mut().create_linked_doc(
                        "Kept Import",
                        EditorDocMode::Page,
                        None,
                    );
                    w.defer(cx, move |w, cx| cb2(imp, w, cx));
                })
                .unwrap();
        });
        let _ = session.settle();
        let (inserted_kept_imp, doc_kept) = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    let snap = v.page().unwrap().read_page_snapshot().unwrap();
                    let inserted =
                        blocksuite_playground_doc::refs::extract_outbound_doc_refs(&snap)
                            .into_iter()
                            .any(|e| e.source_block_id == block && e.target_doc_id == "kept-imp");
                    let kept = v
                        .doc_directory()
                        .query_linked_docs(&blocksuite_editor::directory::DocQueryRequest::new(
                            "Kept Import",
                            5,
                        ))
                        .unwrap()
                        .items
                        .iter()
                        .any(|m| m.doc.title == "Kept Import");
                    (inserted, kept)
                })
                .unwrap()
        });
        assert!(doc_kept, "imported doc must remain in directory");
        assert!(
            !inserted_kept_imp,
            "missing @query must skip chip insertion at stale utf16 offset"
        );
    }

    #[test]
    fn table_in_cell_at_trigger_mouse_resize_drag_and_axis_menu() {
        let mut state = DocState::new("table-interaction", 71).unwrap();
        state
            .workspace
            .create_page(crate::HOME_PAGE_ID, "T", 1)
            .unwrap();
        let p = state.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
        p.add_block("page", BlockSpec::Page { title: "T".into() }, None, None, 1)
            .unwrap();
        p.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )
        .unwrap();
        p.add_block(
            "tbl",
            BlockSpec::Table {
                rows: vec![
                    vec!["A1".into(), "B1".into()],
                    vec!["A2".into(), "B2".into()],
                ],
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        let mut dir = InMemoryDocDirectory::new();
        dir.upsert(EditorDocSummary {
            id: EditorDocId("ref-target".into()),
            title: "Target Spec".into(),
            mode: EditorDocMode::Page,
            updated_at_ms: 100,
        });
        let platform = ui::HeadlessPlatform::new(1280, 900, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(900.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut v = PlaygroundView::new(cx);
                        v.set_document(state, cx);
                        v.set_doc_directory(Box::new(dir));
                        v
                    })
                },
            )
            .unwrap()
        });
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();

        let (r0, c0) = app.update(|cx| {
            win.update(cx, |v, _, _| {
                let BlockContent::Table(t) =
                    &v.page_snapshot().unwrap().block("tbl").unwrap().content
                else {
                    panic!("expected table");
                };
                (t.rows[0].row_id.clone(), t.columns[0].column_id.clone())
            })
            .unwrap()
        });

        // 1. Focus first cell, type `@`, capture evidence, select doc 0 -> inline LinkedPage chip.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.focus_table_cell("tbl".into(), r0.clone(), c0.clone(), None, w, cx);
                v.replace_text_in_range(None, "@", w, cx);
                assert!(v.overlays().linked_doc_menu().is_some());
            })
            .unwrap();
        });
        platform.advance_clock(Duration::from_millis(200));
        hw.request_frame();
        let table_at_snap = app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        maybe_save_evidence(&app, win, &table_at_snap, "05-table-cell-at-menu-after.png");
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.dispatch_overlay(OverlayEvent::LinkedDocSelect(0), w, cx);
            })
            .unwrap();
        });
        platform.advance_clock(Duration::from_millis(200));
        hw.request_frame();

        // 2. Real mouse drag on column resize handle:
        //    MouseDown -> MouseMove x3 (0 CRDT writes) -> MouseUp (1 CRDT Undo step) -> 1 Cmd+Z Undo.
        let handle_snap_id = format!("overlay.table_col_resize.{c0}");
        let handle_bounds = app.update(|cx| {
            win.update(cx, |_, w, _| {
                w.frame_snapshot()
                    .elements
                    .get(&handle_snap_id)
                    .expect("column resize handle mounted")
                    .bounds
            })
            .unwrap()
        });
        assert!(
            handle_bounds.width <= 9.0,
            "column resize hit zone must be narrow (<= 8px), got {}",
            handle_bounds.width
        );
        let hx = handle_bounds.x + handle_bounds.width * 0.5;
        let hy = handle_bounds.y + handle_bounds.height * 0.5;
        let width_before_drag = app.update(|cx| {
            win.update(cx, |v, _, _| {
                let BlockContent::Table(t) =
                    &v.page_snapshot().unwrap().block("tbl").unwrap().content
                else {
                    panic!("expected table");
                };
                t.columns
                    .iter()
                    .find(|c| c.column_id == c0)
                    .and_then(|c| c.width)
            })
            .unwrap()
        });
        hw.dispatch_input(mouse_down(hx, hy));
        for step in [20.0_f32, 50.0, 80.0] {
            hw.dispatch_input(mouse_move(hx + step, hy, true));
            hw.request_frame();
            // Verify 0 CRDT writes during live drag!
            let mid_width = app.update(|cx| {
                win.update(cx, |v, _, _| {
                    let BlockContent::Table(t) =
                        &v.page_snapshot().unwrap().block("tbl").unwrap().content
                    else {
                        panic!("expected table");
                    };
                    t.columns
                        .iter()
                        .find(|c| c.column_id == c0)
                        .and_then(|c| c.width)
                })
                .unwrap()
            });
            assert_eq!(
                mid_width, width_before_drag,
                "MouseMove during column resize must perform 0 CRDT writes"
            );
        }
        hw.dispatch_input(mouse_up(hx + 80.0, hy));
        hw.request_frame();
        let width_after_drop = app.update(|cx| {
            win.update(cx, |v, _, _| {
                let BlockContent::Table(t) =
                    &v.page_snapshot().unwrap().block("tbl").unwrap().content
                else {
                    panic!("expected table");
                };
                t.columns
                    .iter()
                    .find(|c| c.column_id == c0)
                    .and_then(|c| c.width)
            })
            .unwrap()
        });
        assert!(
            width_after_drop.is_some_and(|w| w >= 190.0),
            "MouseUp must commit resized column width, got {width_after_drop:?}"
        );
        // 1 single Undo must revert the entire resize drag!
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.history(false, w, cx).unwrap();
            })
            .unwrap();
        });
        hw.request_frame();
        let width_after_undo = app.update(|cx| {
            win.update(cx, |v, _, _| {
                let BlockContent::Table(t) =
                    &v.page_snapshot().unwrap().block("tbl").unwrap().content
                else {
                    panic!("expected table");
                };
                t.columns
                    .iter()
                    .find(|c| c.column_id == c0)
                    .and_then(|c| c.width)
            })
            .unwrap()
        });
        assert_eq!(
            width_after_undo, width_before_drag,
            "1 Undo must revert the entire column resize drag"
        );

        // 3. Hover table so the three-dot axis pills appear, click Row pill -> axis menu opens ->
        //    `Escape` dismisses it, then click Col pill -> outside click dismisses it!
        let tbl_bounds = app.update(|cx| {
            win.update(cx, |_, w, _| {
                w.frame_snapshot()
                    .elements
                    .get("page.block.tbl")
                    .expect("table block mounted")
                    .bounds
            })
            .unwrap()
        });
        hw.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: point(
                px(tbl_bounds.x + tbl_bounds.width * 0.5),
                px(tbl_bounds.y + tbl_bounds.height * 0.5),
            ),
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
        platform.advance_clock(std::time::Duration::from_millis(250));
        platform.run_until_parked();
        hw.request_frame();
        let row_menu_btn = app.update(|cx| {
            win.update(cx, |_, w, _| {
                w.frame_snapshot()
                    .elements
                    .get("overlay.table_hover.row_pill")
                    .expect("row_pill button mounted")
                    .bounds
            })
            .unwrap()
        });
        let rmx = row_menu_btn.x + row_menu_btn.width * 0.5;
        let rmy = row_menu_btn.y + row_menu_btn.height * 0.5;
        hw.dispatch_input(mouse_down(rmx, rmy));
        hw.dispatch_input(mouse_up(rmx, rmy));
        hw.request_frame();
        let axis_open_snap = app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        assert!(
            axis_open_snap
                .elements
                .contains_key("overlay.table_toolbar.axis_menu"),
            "clicking Row ··· must open axis_menu"
        );
        maybe_save_evidence(
            &app,
            win,
            &axis_open_snap,
            "06-table-toolbar-axis-menu-after.png",
        );

        // Escape closes axis menu while keeping table cell focused.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                assert!(v.table_cell_key_down(&key_with_mods("escape", false, false), w, cx));
                assert!(v.active_table_cell().is_some());
            })
            .unwrap();
        });
        hw.request_frame();
        let after_esc = app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        assert!(
            !after_esc
                .elements
                .contains_key("overlay.table_toolbar.axis_menu"),
            "Escape must dismiss table axis_menu"
        );

        // Click Col pill then click outside -> on_mouse_down_out dismisses axis_menu.
        let col_menu_btn = after_esc
            .elements
            .get("overlay.table_hover.col_pill")
            .expect("col_pill button mounted")
            .bounds;
        let cmx = col_menu_btn.x + col_menu_btn.width * 0.5;
        let cmy = col_menu_btn.y + col_menu_btn.height * 0.5;
        hw.dispatch_input(mouse_down(cmx, cmy));
        hw.dispatch_input(mouse_up(cmx, cmy));
        hw.request_frame();
        let col_menu_open = app.update(|cx| {
            win.update(cx, |_, w, _| {
                w.frame_snapshot()
                    .elements
                    .contains_key("overlay.table_toolbar.axis_menu")
            })
            .unwrap()
        });
        assert!(col_menu_open, "clicking Col ··· must open axis_menu");
        hw.dispatch_input(mouse_down(12.0, 120.0));
        hw.dispatch_input(mouse_up(12.0, 120.0));
        hw.request_frame();
        let col_menu_after_out = app.update(|cx| {
            win.update(cx, |_, w, _| {
                w.frame_snapshot()
                    .elements
                    .contains_key("overlay.table_toolbar.axis_menu")
            })
            .unwrap()
        });
        assert!(
            !col_menu_after_out,
            "clicking outside must dismiss table axis_menu"
        );
    }

    #[test]
    fn slash_preview_suppressed_on_phone_and_non_overlapping_on_desktop() {
        // 1. Phone (390x844): after >= 850ms with `/` and `/mind` open, zero preview card
        //    primitives are painted and `overlay.slash_menu` stays unoccluded.
        let platform = ui::HeadlessPlatform::new(390, 844, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        PlaygroundView::with_options(
                            crate::PlaygroundOptions::for_form_factor(crate::FormFactor::Phone),
                            cx,
                        )
                    })
                },
            )
            .unwrap()
        });
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        let block = "showcase-intro";
        for query in ["", "mind"] {
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    v.dispatch_overlay(
                        OverlayEvent::SetSelection(Some(ActiveSelection::caret(block, 0))),
                        w,
                        cx,
                    );
                    v.dispatch_overlay(
                        OverlayEvent::OpenSlashMenu {
                            block_id: block.into(),
                            utf16_offset: 0,
                        },
                        w,
                        cx,
                    );
                    if !query.is_empty() {
                        v.dispatch_overlay(
                            OverlayEvent::SetSlashQuery {
                                query: query.into(),
                                in_document: false,
                            },
                            w,
                            cx,
                        );
                    }
                })
                .unwrap();
            });
            platform.advance_clock(Duration::from_millis(900));
            platform.run_until_parked();
            hw.request_frame();
            let snap = app.update(|cx| {
                win.update(cx, |_, w, _| w.frame_snapshot().clone())
                    .unwrap()
            });
            assert!(
                snap.elements.contains_key("overlay.slash_menu"),
                "Phone slash menu must be mounted for query `{query}`"
            );
            assert!(
                !snap.elements.contains_key("overlay.slash_menu.preview"),
                "Phone 390x844 must never paint Slash preview card after >=850ms for query `{query}`"
            );
            if query.is_empty() {
                assert!(
                    !snap
                        .elements
                        .contains_key("overlay.slash_menu.item.other_headings"),
                    "Phone 390x844 must flatten H4-H6 instead of showing Other Headings submenu"
                );
                assert!(
                    snap.elements.contains_key("overlay.slash_menu.item.h4"),
                    "Phone 390x844 unfiltered Slash menu must expose H4 flatly"
                );
                if let Ok(dir) = std::env::var("POPOVERS_EVIDENCE_DIR") {
                    let out_dir = std::path::PathBuf::from(dir);
                    std::fs::create_dir_all(&out_dir).expect("create evidence dir");
                    let img = app
                        .update(|cx| win.update(cx, |_, w, _| w.render_to_image()).unwrap())
                        .expect("render phone slash menu");
                    img.save(out_dir.join("07-touch-slash-flat-h4-h6.png"))
                        .expect("save phone slash menu PNG");
                }
            }
        }

        // 2. Desktop (1280x800): shows preview card after 800ms without intersecting menu_rect,
        //    keeps Other Headings submenu, and hides preview once the selected row scrolls out.
        let desktop = open(1280, 800, PlaygroundTheme::Light);
        desktop.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            block, 0,
        ))));
        desktop.overlay(OverlayEvent::OpenSlashMenu {
            block_id: block.into(),
            utf16_offset: 0,
        });
        let _ = desktop.settle();
        desktop
            .platform
            .advance_clock(Duration::from_millis(SLASH_PREVIEW_DELAY_MS as u64 + 50));
        desktop.platform.run_until_parked();
        let desk_snap = desktop.frame();
        assert!(
            desk_snap
                .elements
                .contains_key("overlay.slash_menu.item.other_headings"),
            "Desktop unfiltered Slash menu must keep Other Headings submenu"
        );
        let menu_b = element(&desk_snap, "overlay.slash_menu").bounds;
        let prev_b = element(&desk_snap, "overlay.slash_menu.preview").bounds;
        let disjoint = prev_b.x >= menu_b.x + menu_b.width || prev_b.x + prev_b.width <= menu_b.x;
        assert!(
            disjoint,
            "Desktop preview card must never intersect menu_rect: menu={menu_b:?}, preview={prev_b:?}"
        );
        desktop.overlay(OverlayEvent::SlashScroll(-600.0));
        let scrolled_snap = desktop.frame();
        assert!(
            !scrolled_snap
                .elements
                .contains_key("overlay.slash_menu.preview"),
            "Desktop Slash preview card must hide when selected row scrolls out of viewport"
        );
    }

    #[test]
    fn slash_surface_ref_insert_selects_reference_and_dated_subtitles() {
        let session = open(1280, 900, PlaygroundTheme::Light);
        let block = "showcase-intro";
        let view =
            |f: &dyn Fn(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>)| {
                session
                    .app
                    .update(|cx| session.window.update(cx, |v, w, cx| f(v, w, cx)).unwrap());
            };
        // 2026-03-09 12:00:00 UTC
        view(&|v, _, _| {
            v.set_calendar_clock(Some(Rc::new(|| (1_773_057_600_000, 0))));
        });

        // A typed `/` opens the menu with the local calendar, and the `Date` rows show dates.
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            block, 0,
        ))));
        view(&|v, w, cx| {
            v.replace_text_in_range(None, "/", w, cx);
        });
        let _ = session.frame();
        let context = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    v.overlays().slash_menu().map(|menu| menu.context.clone())
                })
                .unwrap()
        });
        let context = context.expect("a typed `/` opens the Slash menu");
        let entries = slash_entries_in_context("", true, true, true, context.clone());
        for (id, date, icon) in [
            ("date_today", "2026-03-09", "TodayIcon"),
            ("date_tomorrow", "2026-03-10", "TomorrowIcon"),
            ("date_yesterday", "2026-03-08", "YesterdayIcon"),
            ("date_now", "2026-03-09 12:00", "NowIcon"),
        ] {
            let entry = entries.iter().find(|entry| entry.id() == id).unwrap();
            assert_eq!(entry.description(&context), date, "{id}");
            assert_eq!(entry.icon(), icon, "{id}");
        }
        // Embed item descriptions match Web 0.27.5.
        for (id, expected_desc) in [
            ("embed_iframe", "For Google Drive, and more."),
            ("embed_github", "Link to a GitHub repository."),
            ("embed_figma", "Embed a Figma document."),
            ("embed_loom", "Embed a Loom video."),
        ] {
            let entry = entries.iter().find(|entry| entry.id() == id).unwrap();
            assert_eq!(entry.description(&context), expected_desc, "{id}");
        }
        // Programmatic `OpenSlashMenu` also populates the local calendar clock for Date subtitles.
        session.overlay(OverlayEvent::CloseSlashMenu);
        session.overlay(OverlayEvent::OpenSlashMenu {
            block_id: block.to_string(),
            utf16_offset: 0,
        });
        let _ = session.frame();
        let open_ctx = session
            .app
            .update(|cx| {
                session
                    .window
                    .update(cx, |v, _, _| {
                        v.overlays().slash_menu().map(|menu| menu.context.clone())
                    })
                    .unwrap()
            })
            .expect("OpenSlashMenu opens the Slash menu");
        let open_entries = slash_entries_in_context("", true, true, true, open_ctx.clone());
        for (id, date) in [
            ("date_today", "2026-03-09"),
            ("date_tomorrow", "2026-03-10"),
            ("date_yesterday", "2026-03-08"),
            ("date_now", "2026-03-09 12:00"),
        ] {
            let entry = open_entries.iter().find(|entry| entry.id() == id).unwrap();
            assert_eq!(entry.description(&open_ctx), date, "OpenSlashMenu {id}");
        }
        // The showcase frame and group follow `Mind Map` in `Edgeless Element`.
        let edgeless: Vec<&str> = entries
            .iter()
            .filter(|entry| entry.group() == "Edgeless Element")
            .map(SlashEntry::id)
            .collect();
        assert_eq!(
            edgeless,
            [
                "edgeless_frame",
                "edgeless_mindmap",
                "frame_showcase-frame",
                "group_workflow"
            ]
        );
        session.overlay(OverlayEvent::CloseSlashMenu);

        // The block after `block`, the block selection, and the ids a copy takes.
        let state = || {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, _| {
                        let snap = v.page_snapshot().unwrap();
                        let root = snap.root.as_ref().unwrap();
                        let parent = root
                            .walk()
                            .find(|n| n.children.iter().any(|c| c.id == block))
                            .unwrap();
                        let slot = parent.children.iter().position(|c| c.id == block).unwrap();
                        let next = parent.children[slot + 1].clone();
                        let copied: Vec<String> = v
                            .block_selection_slice()
                            .map(|slice| slice.content.into_iter().map(|b| b.id).collect())
                            .unwrap_or_default();
                        (
                            next.id,
                            next.content,
                            v.editor.block_selection.clone(),
                            copied,
                        )
                    })
                    .unwrap()
            })
        };
        // Existing frames and groups, then the new frame and mind map.
        for (query, row_id, title, reference, ref_flavour) in [
            (
                "workspace overview",
                "frame_showcase-frame",
                "Frame: Workspace Overview",
                Some("showcase-frame"),
                "affine:frame",
            ),
            (
                "research workflow",
                "group_workflow",
                "Group: Research workflow",
                Some("workflow"),
                "group",
            ),
            ("frame", "edgeless_frame", "Frame", None, "affine:frame"),
            ("mind map", "edgeless_mindmap", "Mind Map", None, "mindmap"),
        ] {
            session.overlay(OverlayEvent::OpenSlashMenu {
                block_id: block.into(),
                utf16_offset: 0,
            });
            session.overlay(OverlayEvent::SetSlashQuery {
                query: query.into(),
                in_document: false,
            });
            let menu = session.frame();
            let row = element(&menu, &format!("overlay.slash_menu.item.{row_id}"));
            assert!(row.focused, "{row_id} is the best match for `{query}`");
            assert_eq!(row.text.as_deref(), Some(title));
            let (before_next, _, _, _) = state();

            session.overlay(OverlayEvent::SlashExecute(0));
            let _ = session.frame();
            let (ref_id, content, selected, copied) = state();
            let BlockContent::SurfaceRef {
                reference: r,
                ref_flavour: f,
                ..
            } = content
            else {
                panic!("{query}: {content:?}");
            };
            assert_eq!(f, ref_flavour, "{query}");
            assert!(reference.is_none_or(|reference| r == reference), "{query}");
            // `insertSurfaceRefAndSelect`: the new reference is the only selected block.
            assert_eq!(selected, std::slice::from_ref(&ref_id), "{query}");
            assert_eq!(copied, std::slice::from_ref(&ref_id), "{query}");

            view(&|v, w, cx| {
                v.history(false, w, cx).unwrap();
            });
            let (after_undo_next, _, selected, _) = state();
            assert_eq!(after_undo_next, before_next, "one undo removes {query}");
            assert!(selected.is_empty(), "{query}");
        }
    }

    #[test]
    fn slash_surface_ref_from_empty_numbered_item_removes_it_and_selects_reference() {
        // `insertSurfaceRefBlockCommand` with `removeEmptyLine` for a new frame, an existing
        // frame, and an existing group.
        for query in ["frame", "workspace overview", "research workflow"] {
            let session = open(1280, 900, PlaygroundTheme::Light);
            let note = "showcase-note";
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        let page = v.page_mut().unwrap();
                        let commit = page
                            .structural_edit(1, |page| {
                                for (i, (id, text)) in [("n1", "One"), ("n2", ""), ("n3", "Three")]
                                    .into_iter()
                                    .enumerate()
                                {
                                    let spec = BlockSpec::List {
                                        list_type: ListType::Numbered,
                                        text: text.into(),
                                        checked: false,
                                        order: Some(i as i32 + 1),
                                    };
                                    page.add_block(id, spec, Some(note), Some(i as u64), 1)?;
                                }
                                Ok(())
                            })
                            .unwrap();
                        v.did_edit(commit, None, w, cx);
                    })
                    .unwrap();
            });
            let _ = session.frame();
            let read = || {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |v, _, _| {
                            let snap = v.page_snapshot().unwrap();
                            let kids: Vec<String> = snap.block(note).unwrap().children[..3]
                                .iter()
                                .map(|c| c.id.clone())
                                .collect();
                            let order = match &snap.block("n3").unwrap().content {
                                BlockContent::List { order, .. } => *order,
                                _ => None,
                            };
                            (kids, order, v.editor.block_selection.clone())
                        })
                        .unwrap()
                })
            };
            let before = read();
            assert_eq!(before.0, ["n1", "n2", "n3"], "{query}");

            session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                "n2", 0,
            ))));
            session.overlay(OverlayEvent::OpenSlashMenu {
                block_id: "n2".into(),
                utf16_offset: 0,
            });
            session.overlay(OverlayEvent::SetSlashQuery {
                query: query.into(),
                in_document: false,
            });
            let _ = session.frame();
            session.overlay(OverlayEvent::SlashExecute(0));
            let _ = session.frame();
            let (kids, order, selected) = read();
            assert_eq!(kids[0], "n1", "{query}");
            assert_eq!(kids[2], "n3", "{query}");
            assert!(
                !kids.contains(&"n2".to_string()),
                "{query}: the empty item is removed"
            );
            assert_eq!(
                selected,
                [kids[1].clone()],
                "{query}: the reference is selected"
            );
            assert_eq!(
                order,
                Some(1),
                "{query}: the run after the reference starts again"
            );

            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.history(false, w, cx).unwrap();
                    })
                    .unwrap();
            });
            let (kids, order, _) = read();
            assert_eq!(
                (kids, order),
                (before.0, before.1),
                "{query}: one undo restores both"
            );
        }
    }

    #[test]
    fn slash_callout_keeps_empty_paragraph_bullet_and_checked_todo_sources() {
        let session = open(1280, 900, PlaygroundTheme::Light);
        let note = "showcase-note";
        let sources = [
            (
                "callout-paragraph",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
            ),
            (
                "callout-bullet",
                BlockSpec::List {
                    list_type: ListType::Bulleted,
                    text: String::new(),
                    checked: false,
                    order: None,
                },
            ),
            (
                "callout-todo",
                BlockSpec::List {
                    list_type: ListType::Todo,
                    text: String::new(),
                    checked: true,
                    order: None,
                },
            ),
        ];
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let page = v.page_mut().unwrap();
                    let commit = page
                        .structural_edit(1, |page| {
                            for (i, (id, spec)) in sources.iter().enumerate() {
                                page.add_block(*id, spec.clone(), Some(note), Some(i as u64), 1)?;
                            }
                            Ok(())
                        })
                        .unwrap();
                    v.did_edit(commit, None, w, cx);
                })
                .unwrap();
        });
        let _ = session.frame();
        // The source's text, whether it is a checked to-do, and the flavour and child count of
        // the block after it.
        let read = |id: &str| {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, _| {
                        let snap = v.page_snapshot().unwrap();
                        let parent = snap.block(note).unwrap();
                        let slot = parent.children.iter().position(|c| c.id == id).unwrap();
                        let source = &parent.children[slot];
                        let checked = matches!(
                            source.content,
                            BlockContent::List {
                                kind: ListType::Todo,
                                checked: true,
                                ..
                            }
                        );
                        let next = &parent.children[slot + 1];
                        (
                            v.block_text(id).unwrap().to_string(),
                            source.flavour.clone(),
                            checked,
                            next.flavour.clone(),
                            next.children.len(),
                        )
                    })
                    .unwrap()
            })
        };

        for (id, spec) in &sources {
            let flavour = match spec {
                BlockSpec::Paragraph { .. } => "affine:paragraph",
                _ => "affine:list",
            };
            let checked = matches!(spec, BlockSpec::List { checked: true, .. });
            session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                *id, 0,
            ))));
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.replace_text_in_range(None, "/", w, cx);
                        v.replace_text_in_range(None, "callout", w, cx);
                    })
                    .unwrap();
            });
            let _ = session.frame();
            session.key("enter");
            let _ = session.frame();
            assert_eq!(
                read(id),
                (
                    String::new(),
                    flavour.to_string(),
                    checked,
                    "affine:callout".to_string(),
                    1
                ),
                "`/callout` keeps {id} and adds a callout with one paragraph after it"
            );
        }
        let evidence = session.settle();
        maybe_save_evidence(
            &session.app,
            session.window,
            &evidence,
            "callout-empty-sources-after.png",
        );

        // One undo restores the typed `/callout` and removes its callout; the next undo
        // removes the typing.
        let undo = || {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.history(false, w, cx).unwrap();
                    })
                    .unwrap();
            })
        };
        for (id, spec) in sources.iter().rev() {
            let checked = matches!(spec, BlockSpec::List { checked: true, .. });
            undo();
            let (text, _, is_checked, next, _) = read(id);
            assert_eq!(text, "/callout", "{id}");
            assert_eq!(is_checked, checked, "{id}");
            assert_ne!(next, "affine:callout", "{id}");
            undo();
            assert_eq!(read(id).0, "", "{id}");
        }
    }

    #[test]
    fn slash_frame_and_mind_map_find_space_and_number_frames() {
        // The showcase canvas: a frame at `[-40,-60,1240,1320]` (right edge 1200), and notes
        // and shapes that all end left of x = 1200. Without that frame, the new frames are the
        // first ones of the document.
        for (keep_showcase_frame, frames_after) in [
            (
                true,
                [
                    ("Frame 2", "[1220,0,1600,900]"),
                    ("Frame 3", "[2840,0,1600,900]"),
                ],
            ),
            (
                false,
                [
                    ("Frame 1", "[1180,0,1600,900]"),
                    ("Frame 2", "[2800,0,1600,900]"),
                ],
            ),
        ] {
            let session = open(1280, 900, PlaygroundTheme::Light);
            if !keep_showcase_frame {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |v, w, cx| {
                            let commit = v
                                .page_mut()
                                .unwrap()
                                .delete_block_subtree("showcase-surface", "showcase-frame", 1)
                                .unwrap();
                            v.did_edit(commit, None, w, cx);
                        })
                        .unwrap();
                });
            }
            let run = |query: &str| {
                session.overlay(OverlayEvent::OpenSlashMenu {
                    block_id: "showcase-intro".into(),
                    utf16_offset: 0,
                });
                session.overlay(OverlayEvent::SetSlashQuery {
                    query: query.into(),
                    in_document: false,
                });
                let _ = session.frame();
                session.overlay(OverlayEvent::SlashExecute(0));
                let _ = session.frame();
            };
            // The frames as `(title, xywh)` and the shape bounds, in canvas order.
            let canvas = || {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |v, _, _| {
                            let snap = v.page_snapshot().unwrap();
                            let surface = snap.block("showcase-surface").unwrap();
                            let frames: Vec<(String, String)> = surface
                                .children
                                .iter()
                                .filter_map(|c| match &c.content {
                                    BlockContent::Frame { title, xywh } => {
                                        Some((title.plain.clone(), xywh.clone()))
                                    }
                                    _ => None,
                                })
                                .collect();
                            let BlockContent::Surface { elements, .. } = &surface.content else {
                                panic!("showcase-surface is a surface");
                            };
                            let shapes: Vec<String> = elements
                                .iter()
                                .filter(|e| {
                                    e.props.get("type").and_then(|t| t.as_str()) == Some("shape")
                                })
                                .filter_map(|e| Some(e.props.get("xywh")?.as_str()?.to_string()))
                                .collect();
                            (frames, shapes)
                        })
                        .unwrap()
                })
            };

            run("frame");
            run("frame");
            let (frames, shapes_before) = canvas();
            let frames: Vec<(&str, &str)> = frames[frames.len() - 2..]
                .iter()
                .map(|(title, xywh)| (title.as_str(), xywh.as_str()))
                .collect();
            assert_eq!(
                frames, frames_after,
                "`findSpace` moves each frame 20 px past the content it hits"
            );
            if keep_showcase_frame {
                run("mind map");
                let (_, shapes) = canvas();
                let placed = &shapes[shapes_before.len()..];
                assert_eq!(placed[0], "[4590,75,145,50]");
                for (shape_xywh, expected_y) in placed[1..].iter().zip([32.5_f32, 82.5, 132.5]) {
                    let parsed = blocksuite_editor::edgeless::parse_xywh(shape_xywh)
                        .expect("valid child xywh");
                    assert_eq!(parsed.x, 5035.0, "{shape_xywh}");
                    assert_eq!(parsed.y, expected_y, "{shape_xywh}");
                    assert!(
                        parsed.w >= 96.0,
                        "child width must fit 'Text' cleanly (>= 96 px): {shape_xywh}"
                    );
                    assert_eq!(parsed.h, 35.0, "{shape_xywh}");
                }
            }
        }
    }

    #[test]
    fn slash_copy_in_readonly_performs_zero_crdt_updates() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let block = "showcase-intro";
        let (rev_before, text_before) = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let len = v.block_text(block).unwrap().encode_utf16().count();
                    v.dispatch_overlay(
                        OverlayEvent::SetSelection(Some(ActiveSelection::caret(block, len))),
                        w,
                        cx,
                    );
                    v.replace_text_in_range(None, "/", w, cx);
                    v.replace_text_in_range(None, "copy", w, cx);
                    assert!(v.overlays().slash_menu().is_some());
                    v.set_page_readonly(true, cx);
                    (
                        v.page().unwrap().revision(),
                        v.block_text(block).unwrap().to_string(),
                    )
                })
                .unwrap()
        });
        let _ = session.frame();
        session.overlay(OverlayEvent::SlashExecute(0));
        let _ = session.frame();
        let (rev_after, text_after, copied_text) = session.app.update(|cx| {
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            let (rev, text) = session
                .window
                .update(cx, |v, _, _| {
                    (
                        v.page().unwrap().revision(),
                        v.block_text(block).unwrap().to_string(),
                    )
                })
                .unwrap();
            (rev, text, copied)
        });
        assert_eq!(
            rev_after, rev_before,
            "executing /copy in page_readonly must perform 0 CRDT updates"
        );
        assert_eq!(
            text_after, text_before,
            "executing /copy in page_readonly must not delete `/copy` trigger text"
        );
        assert!(
            copied_text
                .as_deref()
                .is_some_and(|s| s.contains(&text_before)),
            "executing /copy in page_readonly must copy block content to clipboard, got {copied_text:?}"
        );
    }

    #[test]
    fn table_col_resize_grip_clips_to_visible_table_bottom_when_scrolled() {
        let mut state = DocState::new("table-scroll-clip", 79).unwrap();
        state
            .workspace
            .create_page(crate::HOME_PAGE_ID, "Scroll Table", 1)
            .unwrap();
        let p = state.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
        p.add_block(
            "page",
            BlockSpec::Page {
                title: "Scroll Table".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        p.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )
        .unwrap();
        for i in 0..8 {
            p.add_block(
                &format!("p-top-{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: blocksuite_playground_doc::schema::ParagraphType::Text,
                    text: format!("Top spacer paragraph {i}"),
                },
                Some("note"),
                None,
                3 + i,
            )
            .unwrap();
        }
        p.add_block(
            "tbl",
            BlockSpec::Table {
                rows: (0..8)
                    .map(|r| vec![format!("R{r}C0"), format!("R{r}C1")])
                    .collect(),
            },
            Some("note"),
            None,
            20,
        )
        .unwrap();
        for i in 0..24 {
            p.add_block(
                &format!("p-bot-{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: blocksuite_playground_doc::schema::ParagraphType::Text,
                    text: format!("Bottom spacer paragraph {i}"),
                },
                Some("note"),
                None,
                30 + i,
            )
            .unwrap();
        }
        let platform = ui::HeadlessPlatform::new(1280, 600, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(600.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut v = PlaygroundView::new(cx);
                        v.set_document(state, cx);
                        v
                    })
                },
            )
            .unwrap()
        });
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();

        let (last_row_id, first_col_id, table_top_y, table_bottom_y) = app.update(|cx| {
            win.update(cx, |v, _, _| {
                let BlockContent::Table(t) =
                    &v.page_snapshot().unwrap().block("tbl").unwrap().content
                else {
                    panic!("expected table");
                };
                let layout = v.flow_layout().expect("layout populated");
                let blk = layout.block("tbl").expect("table block laid out");
                let tbl_bottom = blk
                    .body
                    .table_cells
                    .iter()
                    .map(|c| c.rect.bottom())
                    .fold(0.0_f32, f32::max);
                (
                    t.rows.last().unwrap().row_id.clone(),
                    t.columns[0].column_id.clone(),
                    blk.y,
                    blk.y + tbl_bottom,
                )
            })
            .unwrap()
        });
        // Scroll so the top half of the table is above the viewport while the bottom row stays visible.
        let scroll_y = table_top_y + 140.0;
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.scroll_y = scroll_y;
                v.focus_table_cell("tbl".into(), last_row_id, first_col_id.clone(), None, w, cx);
                cx.notify();
            })
            .unwrap();
        });
        hw.request_frame();

        let snap = app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        let grip = snap
            .elements
            .get(&format!("overlay.table_col_resize.{first_col_id}"))
            .expect("scrolled table resize grip must be mounted")
            .bounds;
        let table_screen_bottom = crate::TOPBAR_HEIGHT + (table_bottom_y - scroll_y);
        assert!(
            grip.y >= crate::TOPBAR_HEIGHT - 0.5,
            "grip top {} must not rise above topbar {}",
            grip.y,
            crate::TOPBAR_HEIGHT
        );
        assert!(
            grip.y + grip.height <= table_screen_bottom + 0.5,
            "grip bottom ({} + {} = {}) must not extend below table_screen_bottom ({})",
            grip.y,
            grip.height,
            grip.y + grip.height,
            table_screen_bottom
        );
    }

    #[test]
    fn batch_slash_offers_matching_commands_and_ignores_urls_and_unmatched_paths() {
        let enter = KeyDownEvent {
            keystroke: Keystroke {
                key: "enter".to_string(),
                ..Default::default()
            },
            is_held: false,
            prefer_character_input: false,
        };

        let make_doc = || {
            let session = open(1280, 900, PlaygroundTheme::Light);
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, cx| {
                        let page = v.page_mut().unwrap();
                        let snap = page.read_page_snapshot().unwrap();
                        let root = snap.root.as_ref().unwrap();
                        let note_id = root
                            .children
                            .iter()
                            .find(|c| c.is_page_visible_note())
                            .unwrap()
                            .id
                            .clone();
                        let mut t = 2000u64;
                        for child in &root
                            .children
                            .iter()
                            .find(|c| c.id == note_id)
                            .unwrap()
                            .children
                        {
                            t += 1;
                            let _ = page.delete_block_subtree(&note_id, &child.id, t);
                        }
                        page.add_block(
                            "p-batch",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: String::new(),
                            },
                            Some(&note_id),
                            None,
                            t + 1,
                        )
                        .unwrap();
                        v.refresh_document();
                        cx.notify();
                    })
                    .unwrap();
            });
            let _ = session.frame();
            session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                "p-batch", 0,
            ))));
            let _ = session.frame();
            session
        };

        // 1. Single-call `insertText("/table")` and two-call `"/"` + `"table"` both open the
        //    Slash menu with query `"table"`, and `Enter` inserts `affine:table` with no residual
        //    `/table` text. Also cover whitespace-prefixed `"hello /table"`.
        for (chunks, expected_remaining_text) in [
            (&["/table"][..], None),
            (&["/", "table"][..], None),
            (&["hello /table"][..], Some("hello ")),
        ] {
            let session = make_doc();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        for chunk in chunks {
                            v.replace_text_in_range(None, chunk, w, cx);
                        }
                        let menu = v
                            .overlays()
                            .slash_menu()
                            .expect("slash menu must open on typed /table");
                        assert_eq!(menu.query, "table", "chunks={chunks:?}");
                        assert!(menu.query_in_document);
                        v.editor_key_down(&enter, w, cx);
                    })
                    .unwrap();
            });
            let frame = session.frame();
            assert!(
                !frame.elements.contains_key("overlay.slash_menu"),
                "slash menu must close after Enter for {chunks:?}"
            );
            let (has_table, has_slash_residue, kept_text) = session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, _| {
                        let snap = v.page_snapshot().unwrap();
                        let root = snap.root.as_ref().unwrap();
                        let has_table = root.walk().any(|n| n.flavour == "affine:table");
                        let has_slash_residue = root.walk().any(|n| match &n.content {
                            BlockContent::Paragraph { text, .. }
                            | BlockContent::List { text, .. } => text.plain.contains("/table"),
                            _ => false,
                        });
                        let kept_text = snap.block("p-batch").and_then(|n| match &n.content {
                            BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
                            _ => None,
                        });
                        (has_table, has_slash_residue, kept_text)
                    })
                    .unwrap()
            });
            assert!(has_table, "chunks={chunks:?} must insert affine:table");
            assert!(
                !has_slash_residue,
                "chunks={chunks:?} must not leave residual /table in body"
            );
            assert_eq!(
                kept_text.as_deref(),
                expected_remaining_text,
                "chunks={chunks:?}"
            );
        }

        // 2. Batch `insertText("/h1")` + `Enter` converts the paragraph into Heading 1 cleanly.
        let h1_session = make_doc();
        h1_session.app.update(|cx| {
            h1_session
                .window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(None, "/h1", w, cx);
                    assert_eq!(
                        v.overlays().slash_menu().map(|m| m.query.as_str()),
                        Some("h1")
                    );
                    v.editor_key_down(&enter, w, cx);
                })
                .unwrap();
        });
        let _ = h1_session.frame();
        let is_clean_h1 = h1_session.app.update(|cx| {
            h1_session
                .window
                .update(cx, |v, _, _| {
                    matches!(
                        &v.page_snapshot().unwrap().block("p-batch").unwrap().content,
                        BlockContent::Paragraph {
                            kind: ParagraphType::H1,
                            text,
                            ..
                        } if text.plain.is_empty()
                    )
                })
                .unwrap()
        });
        assert!(is_clean_h1, "batch /h1 + Enter must convert to empty H1");

        // 3. Negative table-driven cases: URLs, mid-word paths, leading-space `/ `, and
        //    unmatched path strings must NOT open the Slash menu.
        for negative in [
            "https://example.com",
            "https://example.com/table",
            "foo/bar",
            "foo/table",
            "/ ",
            "/proc",
        ] {
            let session = make_doc();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.replace_text_in_range(None, negative, w, cx);
                        assert!(
                            v.overlays().slash_menu().is_none(),
                            "negative input `{negative}` must not trigger Slash menu"
                        );
                    })
                    .unwrap();
            });
        }

        // The BlockSuite Equation searchAlias "mathBlock, equationBlock" matches "etc".
        let session = make_doc();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, w, cx| {
                    view.replace_text_in_range(None, "/etc", w, cx)
                })
                .unwrap();
        });
        assert!(
            session
                .frame()
                .elements
                .contains_key("overlay.slash_menu.item.equation"),
        );
    }
}
