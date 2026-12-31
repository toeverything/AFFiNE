use std::time::Duration;

use blocksuite_editor::block_flow::{
    CODE_PADDING, FormFactor, code_line_number_default, code_padding_for_form_factor,
};
use blocksuite_playground_doc::{
    read::{BlockContent, ExternalEmbedKind},
    schema::BlockSpec,
};
use ui::{
    ClipboardItem, EntityInputHandler, KeyDownEvent, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, point, px,
};

use super::tests::{element, open, open_with_options};
use super::{
    ActiveSelection, CODE_TOOLBAR_FADE_MS, CODE_TOOLBAR_LEAVE_DELAY_MS, CodeMoreActionKind,
    InlineTargetEnd, OverlayEvent, block_caption_text,
};
use crate::{PlaygroundMode, PlaygroundOptions, PlaygroundTheme};

fn key_event(key: &str, shift: bool, secondary: bool) -> KeyDownEvent {
    let mut modifiers = Modifiers::default();
    modifiers.shift = shift;
    if secondary {
        if cfg!(target_os = "macos") {
            modifiers.platform = true;
        } else {
            modifiers.control = true;
        }
    }
    KeyDownEvent {
        keystroke: Keystroke {
            modifiers,
            key: key.to_string(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    }
}

fn word_key_event(key: &str, shift: bool) -> KeyDownEvent {
    let mut modifiers = Modifiers::default();
    modifiers.shift = shift;
    modifiers.alt = true;
    KeyDownEvent {
        keystroke: Keystroke {
            modifiers,
            key: key.to_string(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    }
}

#[test]
fn inline_caption_covers_all_captioned_families_live_untrimmed_empty_string_and_enter_split() {
    let session = open(1280, 1600, PlaygroundTheme::Light);

    // Seed all 8 captioned block flavours into the page.
    let specs: Vec<(&str, BlockSpec)> = vec![
        (
            "cap-img",
            BlockSpec::Image {
                source_id: "missing".into(),
                width: 200.0,
                height: 120.0,
                caption: String::new(),
                xywh: None,
            },
        ),
        (
            "cap-code",
            BlockSpec::Code {
                language: Some("rust".into()),
                text: "fn main() {}".into(),
                caption: String::new(),
            },
        ),
        (
            "cap-bm",
            BlockSpec::Bookmark {
                url: "https://affine.pro".into(),
                title: Some("AFFiNE".into()),
                description: None,
            },
        ),
        (
            "cap-att",
            BlockSpec::Attachment {
                name: "spec.pdf".into(),
                size: 1024,
                mime_type: "application/pdf".into(),
                source_id: "blob-1".into(),
                embed: false,
                caption: String::new(),
            },
        ),
        (
            "cap-linkdoc",
            BlockSpec::EmbedLinkedDoc {
                page_id: "home".into(),
                style: "horizontal".into(),
                caption: String::new(),
            },
        ),
        (
            "cap-syncdoc",
            BlockSpec::EmbedSyncedDoc {
                page_id: "home".into(),
                caption: String::new(),
            },
        ),
        (
            "cap-ext",
            BlockSpec::ExternalEmbed {
                kind: ExternalEmbedKind::Youtube,
                url: "https://youtube.com/watch?v=123".into(),
                title: Some("Demo".into()),
                description: None,
                html: None,
                caption: String::new(),
            },
        ),
        (
            "cap-sref",
            BlockSpec::SurfaceRef {
                reference: "frame-1".into(),
                ref_flavour: "affine:frame".into(),
                caption: String::new(),
            },
        ),
    ];

    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                let note_id = v
                    .page_snapshot()
                    .unwrap()
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|c| matches!(c.content, BlockContent::Note { .. }))
                    .unwrap()
                    .id
                    .clone();
                let mut now = 100u64;
                for (id, spec) in specs {
                    let page = v.page_mut().unwrap();
                    let _ = page.add_block(id, spec, Some(&note_id), Some(0), now);
                    now += 10;
                }
                v.refresh_document();
                let _ = w;
                cx.notify();
            })
            .unwrap();
    });
    let _ = session.frame();

    // 1. Every one of the 8 captioned families supports in-place editing, live untrimmed writes,
    //    empty string `""` (not null) wire format, and zero detached modal prompt.
    for id in [
        "cap-img",
        "cap-code",
        "cap-bm",
        "cap-att",
        "cap-linkdoc",
        "cap-syncdoc",
        "cap-ext",
        "cap-sref",
    ] {
        session.overlay(OverlayEvent::EditCaption {
            block_id: id.into(),
        });
        let f_open = session.frame();
        assert!(
            !f_open.elements.contains_key("overlay.caption_prompt"),
            "{id}: detached caption prompt must never mount"
        );
        assert!(
            session.view(|v, _| v.active_caption_editor().is_some_and(|e| e.block_id == id)),
            "{id}: in-place caption editor must focus"
        );

        // Live untrimmed write (leading + trailing spaces preserved).
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let _ = v.caption_editor_edit(w, cx, |ed| {
                        ed.input.replace(None, "  hello caption  ")
                    });
                })
                .unwrap();
        });
        let raw_prop = session.view(|v, _| {
            v.page_snapshot()
                .unwrap()
                .block(id)
                .unwrap()
                .props
                .get("prop:caption")
                .cloned()
        });
        assert_eq!(
            raw_prop,
            Some(serde_json::Value::String("  hello caption  ".into())),
            "{id}: caption must save live and untrimmed"
        );

        // Clearing writes `""` (not `null`), and Escape finishes & hides empty slot.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let _ = v.caption_editor_edit(w, cx, |ed| {
                        let len = ed.input.text.encode_utf16().count();
                        ed.input.select(0..len);
                        ed.input.replace(None, "")
                    });
                    assert!(v.caption_editor_key_down(&key_event("escape", false, false), w, cx));
                })
                .unwrap();
        });
        let cleared_prop = session.view(|v, _| {
            v.page_snapshot()
                .unwrap()
                .block(id)
                .unwrap()
                .props
                .get("prop:caption")
                .cloned()
        });
        assert_eq!(
            cleared_prop,
            Some(serde_json::Value::String(String::new())),
            "{id}: empty caption must be stored as empty string, not null"
        );
        assert!(session.view(|v, _| v.active_caption_editor().is_none()));
    }

    // 2. Page-mode Enter splits caption at caret into a new sibling paragraph in 1 undo step.
    session.overlay(OverlayEvent::EditCaption {
        block_id: "cap-code".into(),
    });
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                let _ = v.caption_editor_edit(w, cx, |ed| ed.input.replace(None, "HelloWorld"));
                let _ = v.caption_editor_input(w, cx, |ed| ed.input.select(5..5));
                assert!(v.caption_editor_key_down(&key_event("enter", false, false), w, cx));
            })
            .unwrap();
    });
    let (cap_after, sel_block, sel_text) = session.view(|v, _| {
        let snap = v.page_snapshot().unwrap();
        let cap = block_caption_text(&snap.block("cap-code").unwrap().content)
            .unwrap()
            .to_string();
        let sel = v.editor.selection.as_ref().unwrap();
        assert_eq!(
            sel.focus.offset(),
            0,
            "caret must move to start of new paragraph"
        );
        let para = match &snap.block(&sel.focus.block_id).unwrap().content {
            BlockContent::Paragraph { text, .. } => text.plain.clone(),
            other => panic!("expected paragraph, got {other:?}"),
        };
        (cap, sel.focus.block_id.clone(), para)
    });
    assert_eq!(cap_after, "Hello");
    assert_eq!(sel_text, "World");

    // 1-step Undo removes the split paragraph and restores the pre-split caption.
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                if let Ok(Some(commit)) = v.page_mut().unwrap().undo() {
                    v.did_edit(Some(commit), None, w, cx);
                }
            })
            .unwrap();
    });
    let (cap_undone, para_exists) = session.view(|v, _| {
        let snap = v.page_snapshot().unwrap();
        let cap = block_caption_text(&snap.block("cap-code").unwrap().content)
            .unwrap()
            .to_string();
        (cap, snap.block(&sel_block).is_some())
    });
    assert_eq!(cap_undone, "HelloWorld");
    assert!(!para_exists, "1-step Undo must remove the split paragraph");
}

#[test]
fn code_toolbar_hover_only_more_menu_leave_delay_and_tablet_mobile_defaults() {
    assert!(code_line_number_default(FormFactor::Desktop));
    assert!(!code_line_number_default(FormFactor::Tablet));
    assert!(!code_line_number_default(FormFactor::Phone));
    assert_eq!(
        code_padding_for_form_factor(FormFactor::Desktop),
        CODE_PADDING
    );
    assert_eq!(
        code_padding_for_form_factor(FormFactor::Tablet),
        (12.0, 12.0)
    );
    assert_eq!(
        code_padding_for_form_factor(FormFactor::Phone),
        (12.0, 12.0)
    );

    // 1. Desktop code block at rest has no toolbar; hover mounts borderless icon toolbar + Collapse
    //    even on short blocks (<= 8 lines) + More menu with Wrap & Line number toggles.
    let session = open(1280, 1400, PlaygroundTheme::Light);
    let code_id = "showcase-code";
    let idle = session.frame();
    assert!(
        !idle
            .elements
            .contains_key(&format!("page.block.{code_id}.toolbar")),
        "code block at rest must not show toolbar"
    );
    assert!(
        !idle
            .elements
            .contains_key(&format!("page.block.{code_id}.language")),
        "code block at rest must not show language button"
    );

    let code_bounds = element(&idle, &format!("page.block.{code_id}")).bounds;
    session.pointer(code_bounds.x + 20.0, code_bounds.y + 20.0, false);
    session
        .platform
        .advance_clock(Duration::from_millis(CODE_TOOLBAR_FADE_MS as u64 + 10));
    let hovered = session.frame();
    for suffix in [
        "toolbar",
        "language",
        "copy",
        "collapse",
        "caption_btn",
        "more",
    ] {
        assert!(
            hovered
                .elements
                .contains_key(&format!("page.block.{code_id}.{suffix}")),
            "hovered desktop code block must mount .{suffix}"
        );
    }
    // All four right-side desktop icon buttons must share uniform 28x28 bounds.
    for suffix in ["copy", "collapse", "caption_btn", "more"] {
        let b = element(&hovered, &format!("page.block.{code_id}.{suffix}")).bounds;
        assert_eq!(
            (b.width, b.height),
            (28.0, 28.0),
            "desktop code toolbar .{suffix} must be 28x28"
        );
    }

    // Open More ⋮ menu and toggle Wrap + Line number.
    session.click(&hovered, &format!("page.block.{code_id}.more"));
    session.platform.advance_clock(Duration::from_millis(160));
    let more_open = session.frame();
    for id in ["", ".duplicate", ".delete"] {
        assert!(
            more_open
                .elements
                .contains_key(&format!("overlay.code_more_menu{id}"))
        );
    }
    let toggle_labels = |frame: &ui::FrameSnapshot| {
        ["wrap", "line_number"].map(|id| {
            element(frame, &format!("overlay.code_more_menu.{id}"))
                .text
                .clone()
        })
    };
    assert_eq!(
        toggle_labels(&more_open),
        [
            Some("Cancel wrap".into()),
            Some("Cancel line number".into())
        ]
    );
    session.overlay(OverlayEvent::CodeMoreAction {
        block_id: code_id.into(),
        action: CodeMoreActionKind::Wrap,
    });
    session.overlay(OverlayEvent::CodeMoreAction {
        block_id: code_id.into(),
        action: CodeMoreActionKind::LineNumber,
    });
    let (wrapped, line_num) = session.view(|v, _| {
        let n = v.page_snapshot().unwrap().block(code_id).unwrap().clone();
        let wrap = match &n.content {
            BlockContent::Code { wrap, .. } => *wrap,
            _ => false,
        };
        let ln = n.props.get("prop:lineNumber").and_then(|v| v.as_bool());
        (wrap, ln)
    });
    assert_eq!((wrapped, line_num), (false, Some(false)));
    session.overlay(OverlayEvent::CloseCodeMoreMenu);
    let toolbar = session.frame();
    session.click(&toolbar, &format!("page.block.{code_id}.more"));
    assert_eq!(
        toggle_labels(&session.frame()),
        [Some("Wrap".into()), Some("Line number".into())]
    );

    // Close More menu, move pointer off code block, verify 250ms leave delay + 100ms fade.
    session.overlay(OverlayEvent::CloseCodeMoreMenu);
    session.pointer(4.0, 4.0, false);
    let during_delay = session.frame();
    assert!(
        during_delay
            .elements
            .contains_key(&format!("page.block.{code_id}.toolbar")),
        "toolbar must remain visible during 250ms leave delay"
    );
    session.platform.advance_clock(Duration::from_millis(
        (CODE_TOOLBAR_LEAVE_DELAY_MS + CODE_TOOLBAR_FADE_MS) as u64 + 20,
    ));
    let after_fade = session.frame();
    assert!(
        !after_fade
            .elements
            .contains_key(&format!("page.block.{code_id}.toolbar")),
        "toolbar must unmount after 250ms leave delay + 100ms fade"
    );

    // 2. Tablet & Phone hide the desktop hover toolbar on pointer hover, and mount the
    //    bottom-docked >=44x44pt touch code toolbar when the code block is focused or selected.
    for (ff, width, height) in [
        (FormFactor::Phone, 360u32, 800u32),
        (FormFactor::Tablet, 820u32, 1024u32),
    ] {
        let opts = PlaygroundOptions {
            form_factor: ff,
            ..PlaygroundOptions::default()
        };
        let s = open_with_options(width, height, opts);
        let _ = s.frame();
        s.app.update(|cx| {
            s.window
                .update(cx, |v, _, cx| {
                    if let Some(y) = v.flow_layout().and_then(|l| l.block(code_id).map(|b| b.y)) {
                        v.scroll_y = (y - 80.0).max(0.0);
                        cx.notify();
                    }
                })
                .unwrap();
        });
        let f0 = s.frame();
        let cb = element(&f0, &format!("page.block.{code_id}")).bounds;
        s.pointer(cb.x + 12.0, cb.y + 12.0, false);
        let f_hover = s.frame();
        assert!(
            !f_hover
                .elements
                .contains_key(&format!("page.block.{code_id}.toolbar")),
            "{ff:?} hover alone must not render the desktop hover code toolbar"
        );

        // Focusing the code block mounts the bottom-docked >=44x44pt touch toolbar.
        s.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
            block_id: code_id.into(),
            start_utf16: 0,
            end_utf16: 0,
        })));
        let f_focus = s.frame();
        let tb = element(&f_focus, &format!("page.block.{code_id}.toolbar")).bounds;
        assert!(
            tb.y >= cb.y + 24.0,
            "{ff:?} touch docked code toolbar must sit below first line of code"
        );
        for suffix in ["language", "copy", "caption_btn", "wrap", "delete"] {
            let btn = element(&f_focus, &format!("page.block.{code_id}.{suffix}")).bounds;
            assert!(
                btn.width >= 44.0 && btn.height >= 44.0,
                "{ff:?} touch code toolbar .{suffix} must be >= 44x44pt, got {}x{}",
                btn.width,
                btn.height
            );
        }
        // Click Copy and Wrap before scrolling on 360pt Phone.
        s.click(&f_focus, &format!("page.block.{code_id}.copy"));
        assert_eq!(
            s.view(|v, _| v.overlays().copied_block().map(str::to_string)),
            Some(code_id.to_string())
        );
        s.click(&f_focus, &format!("page.block.{code_id}.wrap"));

        // On 820pt Tablet all strip buttons fit. On 360pt Phone scrolling reveals Collapse.
        let f_scrolled = if width < 500 {
            s.overlay(OverlayEvent::TouchContextBarScroll(-160.0));
            s.frame()
        } else {
            f_focus.clone()
        };
        for suffix in ["line_number", "collapse"] {
            let btn = element(&f_scrolled, &format!("page.block.{code_id}.{suffix}")).bounds;
            assert!(
                btn.width >= 44.0 && btn.height >= 44.0,
                "{ff:?} touch code toolbar .{suffix} must be >= 44x44pt"
            );
        }
        s.click(&f_scrolled, &format!("page.block.{code_id}.line_number"));
        s.click(&f_scrolled, &format!("page.block.{code_id}.collapse"));
        let (wrap_after, ln_after, collapsed_after) = s.view(|v, _| {
            let n = v.page_snapshot().unwrap().block(code_id).unwrap().clone();
            let wrap = match &n.content {
                BlockContent::Code { wrap, .. } => *wrap,
                _ => false,
            };
            (
                wrap,
                n.props.get("prop:lineNumber").and_then(|v| v.as_bool()),
                n.props.get("prop:collapsed").and_then(|v| v.as_bool()),
            )
        });
        assert!(!wrap_after, "{ff:?}: Wrap toggle must flip prop:wrap");
        assert_eq!(
            ln_after,
            Some(true),
            "{ff:?}: Line number toggle must flip false -> true"
        );
        assert_eq!(
            collapsed_after,
            Some(true),
            "{ff:?}: Collapse toggle must flip false -> true"
        );

        // Scroll back on 360pt Phone, then click Language to open overlay.code_lang_picker.
        if width < 500 {
            s.overlay(OverlayEvent::TouchContextBarScroll(160.0));
        }
        let f_back = s.frame();
        s.click(&f_back, &format!("page.block.{code_id}.language"));
        let f_lang = s.frame();
        assert!(f_lang.elements.contains_key("overlay.code_lang_picker"));
        assert!(
            !f_lang
                .elements
                .contains_key(&format!("page.block.{code_id}.toolbar"))
        );
        s.overlay(OverlayEvent::CloseCodeLangPicker);

        // Readonly touch hides write buttons while preserving Copy.
        s.app.update(|cx| {
            s.window
                .update(cx, |v, _, cx| {
                    v.page_readonly = true;
                    cx.notify();
                })
                .unwrap();
        });
        let f_ro = s.frame();
        assert!(
            f_ro.elements
                .contains_key(&format!("page.block.{code_id}.copy"))
        );
        for write_suffix in [
            "language",
            "caption_btn",
            "wrap",
            "line_number",
            "collapse",
            "delete",
        ] {
            assert!(
                !f_ro
                    .elements
                    .contains_key(&format!("page.block.{code_id}.{write_suffix}")),
                "{ff:?} readonly must hide .{write_suffix}"
            );
        }
    }

    // Silence unused import if any.
    let _ = InlineTargetEnd::CommitPreedit;
}

#[test]
fn inline_caption_mobile_keyboard_paste_selection_enter_and_readonly_boundaries() {
    let code_id = "showcase-code";

    // 1. 360pt Phone: entering caption editor via toolbar button or existing caption text
    //    requests software keyboard; readonly blocks it; Escape restores wants_software_keyboard.
    let phone_opts = PlaygroundOptions {
        form_factor: FormFactor::Phone,
        ..PlaygroundOptions::default()
    };
    let phone = open_with_options(360, 800, phone_opts);
    let _ = phone.frame();
    phone.app.update(|cx| {
        phone
            .window
            .update(cx, |v, _, cx| {
                if let Some(y) = v.flow_layout().and_then(|l| l.block(code_id).map(|b| b.y)) {
                    v.scroll_y = (y - 80.0).max(0.0);
                    cx.notify();
                }
            })
            .unwrap();
    });
    let _ = phone.frame();
    assert!(!phone.view(|v, _| v.wants_software_keyboard()));

    // Enter empty caption via toolbar button: wants_software_keyboard == true, caret has standard height.
    phone.overlay(OverlayEvent::EditCaption {
        block_id: code_id.into(),
    });
    let f_empty = phone.frame();
    assert!(phone.view(|v, _| v.wants_software_keyboard()));
    let caret_bounds = element(&f_empty, "page.caption_caret").bounds;
    assert!(
        caret_bounds.height >= 12.0,
        "empty caption placeholder caret must have standard line height, got {}",
        caret_bounds.height
    );

    // Paste multi-line text via Cmd/Ctrl+V: newlines normalize to spaces and save live.
    phone.app.update(|cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("alpha\r\nbeta\ngamma".into()));
        phone
            .window
            .update(cx, |v, w, cx| {
                assert!(v.caption_editor_key_down(&key_event("v", false, true), w, cx));
            })
            .unwrap();
    });
    let pasted = phone.view(|v, _| {
        block_caption_text(&v.page_snapshot().unwrap().block(code_id).unwrap().content)
            .unwrap()
            .to_string()
    });
    assert_eq!(pasted, "alpha beta gamma");

    // Word navigation & word deletion via Alt+Left / Alt+Backspace.
    phone.app.update(|cx| {
        phone
            .window
            .update(cx, |v, w, cx| {
                assert!(v.caption_editor_key_down(&word_key_event("left", false), w, cx));
                assert!(v.caption_editor_key_down(&word_key_event("backspace", false), w, cx));
            })
            .unwrap();
    });
    let after_word_del = phone.view(|v, _| {
        v.active_caption_editor()
            .map(|ed| ed.input.text.clone())
            .unwrap_or_default()
    });
    assert_eq!(after_word_del, "alpha gamma");

    // Escape exits and restores wants_software_keyboard == false.
    phone.app.update(|cx| {
        phone
            .window
            .update(cx, |v, w, cx| {
                assert!(v.caption_editor_key_down(&key_event("escape", false, false), w, cx));
            })
            .unwrap();
    });
    assert!(!phone.view(|v, _| v.wants_software_keyboard()));

    // Clicking existing caption text re-enters caption editor and requests software keyboard.
    let f_with_cap = phone.frame();
    let cap_bounds = element(&f_with_cap, &format!("page.block.{code_id}.caption")).bounds;
    phone.overlay(OverlayEvent::CaptionMouseDown {
        block_id: code_id.into(),
        screen_pos: (cap_bounds.x + 12.0, cap_bounds.y + cap_bounds.height * 0.5),
        click_count: 1,
        shift: false,
    });
    assert!(phone.view(|v, _| v.wants_software_keyboard()));

    // Mouse drag selection updates range and MouseUp clears dragging.
    phone.app.update(|cx| {
        phone
            .window
            .update(cx, |v, w, cx| {
                v.root_mouse_move(
                    &MouseMoveEvent {
                        position: point(
                            px(cap_bounds.x + cap_bounds.width - 4.0),
                            px(cap_bounds.y + cap_bounds.height * 0.5),
                        ),
                        pressed_button: Some(MouseButton::Left),
                        modifiers: Modifiers::default(),
                    },
                    w,
                    cx,
                );
                assert!(v.active_caption_editor().is_some_and(|ed| ed.dragging));
                v.root_mouse_up(
                    &MouseUpEvent {
                        button: MouseButton::Left,
                        position: point(
                            px(cap_bounds.x + cap_bounds.width - 4.0),
                            px(cap_bounds.y + cap_bounds.height * 0.5),
                        ),
                        modifiers: Modifiers::default(),
                        click_count: 1,
                    },
                    w,
                    cx,
                );
                assert!(v.active_caption_editor().is_some_and(|ed| !ed.dragging));
            })
            .unwrap();
    });

    // Page-mode Enter with non-collapsed selection splits at selection.start and preserves selected text.
    phone.app.update(|cx| {
        phone
            .window
            .update(cx, |v, w, cx| {
                let _ = v.caption_editor_edit(w, cx, |ed| {
                    let len = ed.input.text.encode_utf16().count();
                    ed.input.select(0..len);
                    ed.input.replace(None, "HelloWorld")
                });
                let _ = v.caption_editor_input(w, cx, |ed| ed.input.select(5..8));
                assert!(v.caption_editor_key_down(&key_event("enter", false, false), w, cx));
            })
            .unwrap();
    });
    let (cap_left, para_right) = phone.view(|v, _| {
        let snap = v.page_snapshot().unwrap();
        let cap = block_caption_text(&snap.block(code_id).unwrap().content)
            .unwrap()
            .to_string();
        let sel = v.editor.selection.as_ref().unwrap();
        let para = match &snap.block(&sel.focus.block_id).unwrap().content {
            BlockContent::Paragraph { text, .. } => text.plain.clone(),
            other => panic!("expected paragraph, got {other:?}"),
        };
        (cap, para)
    });
    assert_eq!(cap_left, "Hello");
    assert_eq!(
        para_right, "World",
        "Enter with non-collapsed selection must preserve selected text in new paragraph"
    );

    // 2. Edgeless-mode Enter commits & closes caption editor cleanly; edgeless_readonly blocks focus.
    phone.app.update(|cx| {
        phone
            .window
            .update(cx, |v, w, cx| {
                v.set_mode(PlaygroundMode::Edgeless, w, cx);
                v.focus_caption(code_id.into(), None, 1, false, w, cx);
                assert!(v.active_caption_editor().is_some());
                assert!(v.wants_software_keyboard());
                assert!(v.caption_editor_key_down(&key_event("enter", false, false), w, cx));
                assert!(
                    v.active_caption_editor().is_none(),
                    "Edgeless Enter must commit and close caption editor"
                );
                v.edgeless_readonly = true;
                v.focus_caption(code_id.into(), None, 1, false, w, cx);
                assert!(
                    v.active_caption_editor().is_none(),
                    "edgeless_readonly must block focus_caption"
                );
                assert!(!v.wants_software_keyboard());
                v.edgeless_readonly = false;
                v.set_mode(PlaygroundMode::Page, w, cx);
                v.page_readonly = true;
                v.focus_caption(code_id.into(), None, 1, false, w, cx);
                assert!(
                    v.active_caption_editor().is_none(),
                    "page_readonly must block focus_caption"
                );
                assert!(!v.wants_software_keyboard());
            })
            .unwrap();
    });
}

#[cfg(test)]
mod touch_occlusion_and_edgeless_caption {
    use super::*;

    #[test]
    fn phone_code_block_focus_typing_and_newline_stay_above_touch_code_toolbar() {
        let opts = PlaygroundOptions::for_form_factor(FormFactor::Phone);
        let s = open_with_options(390, 844, opts);
        let code_id = "long-code";
        let lines: String = (1..=25)
            .map(|i| format!("let line_{i:02} = {i};"))
            .collect::<Vec<_>>()
            .join("\n");

        s.app.update(|cx| {
            s.window
                .update(cx, |v, _, cx| {
                    let note = v
                        .page_snapshot()
                        .unwrap()
                        .root
                        .as_ref()
                        .unwrap()
                        .children
                        .iter()
                        .find(|c| matches!(c.content, BlockContent::Note { .. }))
                        .unwrap();
                    let note_id = note.id.clone();
                    let insert_idx = note.children.len() as u64;
                    let _ = v.page_mut().unwrap().add_block(
                        code_id,
                        BlockSpec::Code {
                            language: Some("rust".into()),
                            text: lines,
                            caption: String::new(),
                        },
                        Some(&note_id),
                        Some(insert_idx),
                        200,
                    );
                    v.refresh_document();
                    v.set_host_ime_bottom(300.0);
                    v.ime_insets.last_bottom = 300.0;
                    cx.notify();
                })
                .unwrap();
        });
        let _ = s.frame();

        // Scroll so the last line of the 25-line code block starts inside the bottom
        // region that the touch code toolbar + keyboard toolbar will occupy on focus.
        let (click_x, click_y) = s.app.update(|cx| {
            s.window
                .update(cx, |v, w, cx| {
                    let layout = v.flow_layout().unwrap();
                    let block = layout.block(code_id).unwrap();
                    let geom = v.current_page_geometry(f32::from(w.viewport_size().width));
                    let target_screen_y = 460.0_f32;
                    let last_line_world_y = block.y + block.body.height - 20.0;
                    v.scroll_y = (last_line_world_y + crate::TOPBAR_HEIGHT - target_screen_y)
                        .max(0.0)
                        .round();
                    cx.notify();
                    (
                        geom.column_x + block.x + block.body.width - 12.0,
                        crate::TOPBAR_HEIGHT + last_line_world_y - v.scroll_y,
                    )
                })
                .unwrap()
        });
        let _ = s.frame();

        // 1. Tap/click last line to focus without typing: caret must immediately scroll above toolbar.
        s.app.update(|cx| {
            s.window
                .update(cx, |v, w, cx| {
                    v.page_mouse_down(
                        &MouseDownEvent {
                            button: MouseButton::Left,
                            position: point(px(click_x), px(click_y)),
                            modifiers: Modifiers::default(),
                            click_count: 1,
                            first_mouse: false,
                        },
                        w,
                        cx,
                    );
                })
                .unwrap();
        });
        let f1 = s.frame();
        let assert_caret_unoccluded = |frame: &ui::FrameSnapshot, step: &str| {
            let tb = element(frame, &format!("page.block.{code_id}.toolbar")).bounds;
            let caret = element(frame, "page.local_caret").bounds;
            let caret_bottom = caret.y + caret.height;
            assert!(
                caret_bottom <= tb.y,
                "{step}: caret bottom ({caret_bottom}) must stay <= touch code toolbar y ({})",
                tb.y
            );
            let vis_bot = s.app.update(|cx| {
                s.window
                    .update(cx, |v, w, _| {
                        v.document_selection_geometry(w).visible_bottom
                    })
                    .unwrap()
            });
            assert!(
                vis_bot <= tb.y + 1.0,
                "{step}: touch_selection visible_bottom ({vis_bot}) must exclude touch code toolbar y ({})",
                tb.y
            );
        };
        assert_caret_unoccluded(&f1, "initial focus");

        // 2. Type "zz" on the last line.
        s.app.update(|cx| {
            s.window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(None, "zz", w, cx);
                })
                .unwrap();
        });
        let f2 = s.frame();
        assert_caret_unoccluded(&f2, "after typing zz");

        // 3. Press Enter and type "yy" on the new line.
        s.app.update(|cx| {
            s.window
                .update(cx, |v, w, cx| {
                    v.editor_key_down(&key_event("enter", false, false), w, cx);
                    v.replace_text_in_range(None, "yy", w, cx);
                })
                .unwrap();
        });
        let f3 = s.frame();
        assert_caret_unoccluded(&f3, "after Enter and typing yy");
        let code_text =
            s.view(
                |v, _| match &v.page_snapshot().unwrap().block(code_id).unwrap().content {
                    BlockContent::Code { text, .. } => text.clone(),
                    other => panic!("expected code block, got {other:?}"),
                },
            );
        assert!(
            code_text.ends_with("zz\nyy"),
            "expected code block to end with zz\\nyy, got tail: {:?}",
            &code_text[code_text.len().saturating_sub(24)..]
        );

        if let Ok(path) = std::env::var("PHONE_CODE_EVIDENCE_PNG") {
            let img = s
                .app
                .update(|cx| s.window.update(cx, |_, w, _| w.render_to_image()))
                .unwrap()
                .unwrap();
            if let Some(parent) = std::path::Path::new(&path).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            img.save(&path).unwrap();
        }
    }

    #[test]
    fn edgeless_note_caption_click_drag_and_selection_bounds_follow_camera_transform() {
        let s = open(1280, 900, PlaygroundTheme::Light);
        let code_id = "showcase-code";
        let caption = "AlphaBetaGamma";

        s.app.update(|cx| {
            s.window
                .update(cx, |v, w, cx| {
                    let _ = v
                        .page_mut()
                        .unwrap()
                        .set_block_caption(code_id, caption, 100);
                    v.refresh_document();
                    v.set_mode(PlaygroundMode::Edgeless, w, cx);
                })
                .unwrap();
        });
        let _ = s.frame();

        // Apply a non-identity Edgeless camera pan & zoom.
        s.app.update(|cx| {
            s.window
                .update(cx, |v, _, cx| {
                    v.edgeless.camera.zoom = 1.5;
                    v.edgeless.camera.pan_x = 120.0;
                    v.edgeless.camera.pan_y = 80.0;
                    cx.notify();
                })
                .unwrap();
        });
        let _ = s.frame();

        // Compute exact camera-transformed screen coordinates of UTF-16 offsets 5 ("Beta" start)
        // and 9 ("Beta" end), plus the transformed caption slot bounds.
        let (sx_start, sx_end, sy, slot_screen, expected_scale) = s.view(|v, _| {
            let topbar = point(px(0.0), px(crate::TOPBAR_HEIGHT));
            let item = v
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|i| {
                    i.kind == blocksuite_editor::edgeless::SpatialItemKind::Note
                        && v.edgeless
                            .cached_block_layout(&i.id, true)
                            .is_some_and(|l| {
                                l.block(code_id)
                                    .and_then(|b| b.body.caption_slot.as_ref())
                                    .is_some()
                            })
                })
                .expect("Note containing captioned code block must be painted");
            let layout = v.edgeless.cached_block_layout(&item.id, true).unwrap();
            let block = layout.block(code_id).unwrap();
            let slot = block.body.caption_slot.as_ref().unwrap();
            let pad = blocksuite_editor::edgeless::NOTE_CARD_PADDING;
            let to_screen = |lx: f32, ly: f32| {
                let p = v.edgeless.camera.world_to_screen(
                    point(
                        px(item.rect.x + (lx + pad) * item.scale),
                        px(item.rect.y + (ly + pad) * item.scale),
                    ),
                    topbar,
                );
                (f32::from(p.x), f32::from(p.y))
            };
            let (x5, line5) = slot.layout.caret(5);
            let (x9, _) = slot.layout.caret(9);
            let lh = slot.layout.line_height.max(22.0);
            let local_y = block.y + slot.text_origin.1 + (line5 as f32 + 0.5) * lh;
            let (sx5, sy5) = to_screen(block.x + slot.text_origin.0 + x5, local_y);
            let (sx9, _) = to_screen(block.x + slot.text_origin.0 + x9, local_y);
            let (slot_x, slot_y) = to_screen(block.x + slot.rect.x, block.y + slot.rect.y);
            let scale = item.scale * v.edgeless.camera.zoom;
            let slot_screen = blocksuite_editor::block_flow::FlowRect::new(
                slot_x,
                slot_y,
                slot.rect.w * scale,
                slot.rect.h * scale,
            );
            (sx5, sx9, sy5, slot_screen, scale)
        });

        // Click at offset 5 and drag horizontally to offset 9 in screen coordinates.
        s.app.update(|cx| {
            s.window
                .update(cx, |v, w, cx| {
                    v.focus_caption(code_id.into(), Some((sx_start, sy)), 1, false, w, cx);
                    assert_eq!(
                        v.active_caption_editor().unwrap().input.selection,
                        5..5,
                        "Edgeless caption click must hit UTF-16 offset 5 under zoomed/panned camera"
                    );
                    v.root_mouse_move(
                        &MouseMoveEvent {
                            position: point(px(sx_end), px(sy)),
                            pressed_button: Some(MouseButton::Left),
                            modifiers: Modifiers::default(),
                        },
                        w,
                        cx,
                    );
                    v.root_mouse_up(
                        &MouseUpEvent {
                            button: MouseButton::Left,
                            position: point(px(sx_end), px(sy)),
                            modifiers: Modifiers::default(),
                            click_count: 1,
                        },
                        w,
                        cx,
                    );
                    let sel = v.active_caption_editor().unwrap().input.selection.clone();
                    assert_eq!(sel, 5..9, "horizontal drag must select UTF-16 range 5..9");
                    assert_eq!(&caption[sel.start..sel.end], "Beta");
                    assert_eq!(
                        v.caption_character_index_for_point(point(px(sx_end), px(sy)), w),
                        Some(9)
                    );

                    let bounds = v.caption_selection_bounds(sel, w);
                    assert_eq!(bounds.len(), 1);
                    let b = bounds[0];
                    let bx = f32::from(b.origin.x);
                    let by = f32::from(b.origin.y);
                    let bw = f32::from(b.size.width);
                    let bh = f32::from(b.size.height);
                    assert!(
                        bx >= slot_screen.x - 2.0 && bx + bw <= slot_screen.right() + 2.0,
                        "selection X [{bx}, {}] must lie inside transformed caption slot [{}, {}]",
                        bx + bw,
                        slot_screen.x,
                        slot_screen.right()
                    );
                    assert!(
                        by >= slot_screen.y - 2.0 && by + bh <= slot_screen.bottom() + 2.0,
                        "selection Y [{by}, {}] must lie inside transformed caption slot [{}, {}]",
                        by + bh,
                        slot_screen.y,
                        slot_screen.bottom()
                    );
                    assert!(
                        (bw - (sx_end - sx_start).abs()).abs() <= 2.5,
                        "selection width ({bw}) must match scaled span ({}) at scale {expected_scale}",
                        (sx_end - sx_start).abs()
                    );
                })
                .unwrap();
        });
    }
}

#[cfg(test)]
mod code_more_menu_measured_anchor {
    use super::*;
    use blocksuite_editor::overlays::CODE_MORE_MENU_MIN_WIDTH;
    use ui::{
        AppContext, Application, Bounds, Context, Entity, HeadlessPlatform, PlatformInput, Render,
        Window, WindowBounds, WindowOptions, div, prelude::*, size,
    };

    use crate::{HOME_PAGE_ID, PlaygroundView, room_client::DocState};

    fn scroll_code_into_view(session: &super::super::tests::Session, block_id: &str) {
        session.view(|view, cx| {
            let y = view.flow_layout().unwrap().block(block_id).unwrap().y;
            view.scroll_y = (y - 120.0).max(0.0);
            cx.notify();
        });
        let _ = session.frame();
    }

    fn hover_and_open_code_more(
        session: &super::super::tests::Session,
        block_id: &str,
    ) -> ui::FrameSnapshot {
        let f0 = session.frame();
        let cb = element(&f0, &format!("page.block.{block_id}")).bounds;
        session.pointer(cb.x + 20.0, cb.y + 20.0, false);
        session
            .platform
            .advance_clock(Duration::from_millis(CODE_TOOLBAR_FADE_MS as u64 + 20));
        let hovered = session.frame();
        session.click(&hovered, &format!("page.block.{block_id}.more"));
        session.frame()
    }

    #[test]
    fn code_more_menu_measures_full_width_shields_fail_closed_and_keeps_toggle_inside_narrow_panes()
    {
        // 1. Desktop wide viewport: "Cancel line number" + toggle fit with zero overflow,
        //    and `shields_point` fails closed before first prepaint then tracks exact bounds.
        let wide = open(1280, 800, PlaygroundTheme::Light);
        scroll_code_into_view(&wide, "showcase-code");
        wide.overlay(OverlayEvent::ToggleCodeMoreMenu("showcase-code".into()));
        assert!(
            wide.view(|v, _| v.overlays().shields_point(12.0, 12.0)),
            "open code_more_menu must shield fail-closed before first prepaint"
        );
        let frame = wide.frame();
        let menu = element(&frame, "overlay.code_more_menu").bounds;
        let ln_row = element(&frame, "overlay.code_more_menu.line_number").bounds;
        let ln_toggle = element(&frame, "overlay.code_more_menu.line_number.toggle").bounds;
        let wrap_toggle = element(&frame, "overlay.code_more_menu.wrap.toggle").bounds;
        assert!(
            menu.width >= CODE_MORE_MENU_MIN_WIDTH,
            "wide menu width {} must be >= {CODE_MORE_MENU_MIN_WIDTH}",
            menu.width
        );
        assert_eq!(ln_row.height, 30.0, "row must stay single-line");
        for (name, tb) in [("line_number", ln_toggle), ("wrap", wrap_toggle)] {
            assert!(
                tb.width >= 27.5 && tb.width <= 28.5,
                "{name} toggle must keep 28px width, got {}",
                tb.width
            );
            assert!(
                tb.x + tb.width <= menu.x + menu.width - 8.0 - 1.0 + 0.5,
                "{name} toggle right {} overflowed menu inner right {}",
                tb.x + tb.width,
                menu.x + menu.width - 9.0
            );
        }
        assert!(wide.view(|v, _| {
            v.overlays()
                .shields_point(menu.x + menu.width * 0.5, menu.y + menu.height * 0.5)
        }));
        assert!(!wide.view(|v, _| v.overlays().shields_point(4.0, 4.0)));
        wide.overlay(OverlayEvent::CloseCodeMoreMenu);
        assert!(!wide.view(|v, _| {
            v.overlays()
                .shields_point(menu.x + menu.width * 0.5, menu.y + menu.height * 0.5)
        }));

        // 2. Ultra-narrow panes (< 192px and 200px): max_w wins over min_w, toggle stays inside
        //    menu border, and clicking the toggle flips prop:lineNumber exactly once.
        for pane_w in [180u32, 200u32] {
            let narrow = open(pane_w, 800, PlaygroundTheme::Light);
            scroll_code_into_view(&narrow, "showcase-code");
            narrow.overlay(OverlayEvent::ToggleCodeMoreMenu("showcase-code".into()));
            let open_frame = narrow.settle();
            let menu = element(&open_frame, "overlay.code_more_menu").bounds;
            let toggle = element(&open_frame, "overlay.code_more_menu.line_number.toggle").bounds;
            let max_w = pane_w as f32 - 16.0;
            assert!(
                menu.width <= max_w + 0.5,
                "pane {pane_w}: menu width {} exceeded max_w {max_w}",
                menu.width
            );
            assert!(
                menu.x >= 7.5 && menu.x + menu.width <= pane_w as f32 - 7.5,
                "pane {pane_w}: menu {menu:?} overflowed pane"
            );
            assert!(
                toggle.width >= 27.5 && toggle.width <= 28.5,
                "pane {pane_w}: toggle width must stay 28px, got {}",
                toggle.width
            );
            assert!(
                toggle.x + toggle.width <= menu.x + menu.width - 8.0 - 1.0 + 0.5,
                "pane {pane_w}: toggle right {} overflowed inner menu right {}",
                toggle.x + toggle.width,
                menu.x + menu.width - 9.0
            );
            let before_ln = narrow.view(|v, _| {
                v.page_snapshot()
                    .unwrap()
                    .block("showcase-code")
                    .unwrap()
                    .props
                    .get("prop:lineNumber")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true)
            });
            narrow.click(&open_frame, "overlay.code_more_menu.line_number.toggle");
            let after_ln = narrow.view(|v, _| {
                v.page_snapshot()
                    .unwrap()
                    .block("showcase-code")
                    .unwrap()
                    .props
                    .get("prop:lineNumber")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true)
            });
            assert_eq!(
                after_ln, !before_ln,
                "pane {pane_w}: clicking toggle must flip prop:lineNumber exactly once"
            );
        }
    }

    #[test]
    fn code_more_menu_tracks_window_resize_and_page_scroll_without_drift() {
        let session = open(960, 720, PlaygroundTheme::Light);
        scroll_code_into_view(&session, "showcase-code");
        let f_initial = hover_and_open_code_more(&session, "showcase-code");
        let more_960 = element(&f_initial, "page.block.showcase-code.more").bounds;
        let menu_960 = element(&f_initial, "overlay.code_more_menu").bounds;
        assert!(
            ((menu_960.x + menu_960.width) - (more_960.x + more_960.width)).abs() <= 1.0,
            "frame 1 at 960px: menu right {} must align with trigger right {}",
            menu_960.x + menu_960.width,
            more_960.x + more_960.width
        );
        let _ = session.settle();

        // Resize wider (960x720 -> 1440x900) and narrower (600x720): menu right edge tracks ⋮.
        for (idx, (w_px, h_px)) in [(1440.0_f32, 900.0_f32), (600.0_f32, 720.0_f32)]
            .into_iter()
            .enumerate()
        {
            ui::PlatformWindow::resize(&mut session.headless.clone(), size(px(w_px), px(h_px)));
            session.platform.run_until_parked();
            let f_resized = session.frame();
            let more_r = element(&f_resized, "page.block.showcase-code.more").bounds;
            let menu_r = element(&f_resized, "overlay.code_more_menu").bounds;
            if idx == 0 {
                assert!(
                    (more_r.x - more_960.x).abs() > 40.0,
                    "resizing 960->1440 must move code block trigger horizontally"
                );
            }
            assert!(
                ((menu_r.x + menu_r.width) - (more_r.x + more_r.width)).abs() <= 1.0,
                "resized {w_px}x{h_px}: menu right {} drifted from trigger right {}",
                menu_r.x + menu_r.width,
                more_r.x + more_r.width
            );
        }

        // Scroll slightly while ⋮ remains visible: menu y tracks trigger y.
        session.view(|v, cx| {
            v.scroll_y += 40.0;
            cx.notify();
        });
        let f_scrolled = session.frame();
        let more_s = element(&f_scrolled, "page.block.showcase-code.more").bounds;
        let menu_s = element(&f_scrolled, "overlay.code_more_menu").bounds;
        assert!(
            ((menu_s.x + menu_s.width) - (more_s.x + more_s.width)).abs() <= 1.0,
            "scrolled: menu right {} drifted from trigger right {}",
            menu_s.x + menu_s.width,
            more_s.x + more_s.width
        );
        assert!(
            (menu_s.y - (more_s.y + more_s.height + 8.0)).abs() <= 1.0,
            "scrolled: menu y {} drifted from trigger bottom + gap {}",
            menu_s.y,
            more_s.y + more_s.height + 8.0
        );

        // Scroll ⋮ past the top edge of the viewport: menu auto-closes and drops shield.
        let old_cx = menu_s.x + menu_s.width * 0.5;
        let old_cy = menu_s.y + menu_s.height * 0.5;
        session.view(|v, cx| {
            let y = v.flow_layout().unwrap().block("showcase-code").unwrap().y;
            v.scroll_y = y + 80.0;
            cx.notify();
        });
        let f_clipped = session.frame();
        assert!(
            !f_clipped.elements.contains_key("overlay.code_more_menu"),
            "menu must unmount once trigger scrolls out of viewport"
        );
        assert!(session.view(|v, _| v.overlays().code_more_menu().is_none()));
        assert!(
            !session.view(|v, _| v.overlays().shields_point(old_cx, old_cy)),
            "auto-closed menu must leave zero ghost shield"
        );
    }

    struct SplitOffsetHost {
        pane_origin: (f32, f32),
        pane_size: (f32, f32),
        editor: Entity<PlaygroundView>,
    }

    impl Render for SplitOffsetHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().relative().size_full().child(
                div()
                    .absolute()
                    .left(px(self.pane_origin.0))
                    .top(px(self.pane_origin.1))
                    .w(px(self.pane_size.0))
                    .h(px(self.pane_size.1))
                    .child(self.editor.clone()),
            )
        }
    }

    #[test]
    fn code_more_menu_aligns_clicks_and_dismisses_in_nonzero_pane_origin_split_view() {
        let pane_origin = (850.0_f32, 84.0_f32);
        let pane_size = (550.0_f32, 700.0_f32);
        let platform = HeadlessPlatform::new(1440, 820, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let editor_slot: std::rc::Rc<std::cell::RefCell<Option<Entity<PlaygroundView>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let slot_clone = editor_slot.clone();
        let win = app
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1440.0), px(820.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        let editor = cx.new(|cx| {
                            PlaygroundView::with_options(
                                PlaygroundOptions {
                                    theme: PlaygroundTheme::Light,
                                    hide_chrome: true,
                                    ..Default::default()
                                },
                                cx,
                            )
                        });
                        *slot_clone.borrow_mut() = Some(editor.clone());
                        cx.new(|_| SplitOffsetHost {
                            pane_origin,
                            pane_size,
                            editor,
                        })
                    },
                )
            })
            .unwrap();
        let editor = editor_slot.borrow().clone().unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();

        // Scroll showcase-code into view inside the offset pane.
        app.update(|cx| {
            editor.update(cx, |v, cx| {
                let y = v.flow_layout().unwrap().block("showcase-code").unwrap().y;
                v.scroll_y = (y - 120.0).max(0.0);
                cx.notify();
            });
        });
        hw.request_frame();
        platform.run_until_parked();

        let code_bounds = app.update(|cx| {
            win.update(cx, |_, w, _| {
                w.frame_snapshot().elements["page.block.showcase-code"].bounds
            })
            .unwrap()
        });
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(code_bounds.x + 20.0), px(code_bounds.y + 20.0)),
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
        platform.run_until_parked();
        platform.advance_clock(Duration::from_millis(CODE_TOOLBAR_FADE_MS as u64 + 20));
        hw.request_frame();
        platform.run_until_parked();

        let more_bounds = app.update(|cx| {
            win.update(cx, |_, w, _| {
                w.frame_snapshot().elements["page.block.showcase-code.more"].bounds
            })
            .unwrap()
        });
        hw.simulate_click(point(
            px(more_bounds.x + more_bounds.width * 0.5),
            px(more_bounds.y + more_bounds.height * 0.5),
        ));
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();

        let (menu_bounds, toggle_bounds) = app.update(|cx| {
            win.update(cx, |_, w, _| {
                let snap = w.frame_snapshot();
                (
                    snap.elements["overlay.code_more_menu"].bounds,
                    snap.elements["overlay.code_more_menu.line_number.toggle"].bounds,
                )
            })
            .unwrap()
        });
        assert!(
            menu_bounds.x >= pane_origin.0
                && menu_bounds.x + menu_bounds.width <= pane_origin.0 + pane_size.0,
            "menu {menu_bounds:?} must stay inside SplitView pane [{}, {}]",
            pane_origin.0,
            pane_origin.0 + pane_size.0
        );
        assert!(
            ((menu_bounds.x + menu_bounds.width) - (more_bounds.x + more_bounds.width)).abs()
                <= 1.0,
            "SplitView menu right {} must align with trigger right {}",
            menu_bounds.x + menu_bounds.width,
            more_bounds.x + more_bounds.width
        );
        let measured_local = app.update(|cx| {
            editor
                .read(cx)
                .overlays()
                .code_more_menu()
                .and_then(|m| m.measured_rect())
                .expect("measured_rect must be populated on frame 1")
        });
        assert!(
            (menu_bounds.x - (pane_origin.0 + measured_local.x)).abs() <= 1.0
                && (menu_bounds.y - (pane_origin.1 + measured_local.y)).abs() <= 1.0,
            "window bounds {menu_bounds:?} must equal pane_origin {pane_origin:?} + measured_local {measured_local:?}"
        );
        assert!(
            app.update(|cx| {
                editor.read(cx).overlays().shields_point(
                    measured_local.x + measured_local.w * 0.5,
                    measured_local.y + measured_local.h * 0.5,
                )
            }),
            "open SplitView menu must shield pane-local points inside measured_local"
        );
        assert!(
            !app.update(|cx| editor.read(cx).overlays().shields_point(4.0, 4.0)),
            "open SplitView menu must not shield pane-local points outside measured_local"
        );

        // Clicking toggle in window coords flips prop:lineNumber exactly once.
        let before_ln = app.update(|cx| {
            editor
                .read(cx)
                .page_snapshot()
                .unwrap()
                .block("showcase-code")
                .unwrap()
                .props
                .get("prop:lineNumber")
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
        });
        hw.simulate_click(point(
            px(toggle_bounds.x + toggle_bounds.width * 0.5),
            px(toggle_bounds.y + toggle_bounds.height * 0.5),
        ));
        platform.run_until_parked();
        let after_ln = app.update(|cx| {
            editor
                .read(cx)
                .page_snapshot()
                .unwrap()
                .block("showcase-code")
                .unwrap()
                .props
                .get("prop:lineNumber")
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
        });
        assert_eq!(after_ln, !before_ln);

        // Clicking outside the menu inside the SplitView pane dismisses it cleanly.
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(pane_origin.0 + 16.0), px(pane_origin.1 + 16.0)),
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        platform.run_until_parked();
        assert!(app.update(|cx| editor.read(cx).overlays().code_more_menu().is_none()));
        assert!(!app.update(|cx| {
            editor
                .read(cx)
                .overlays()
                .shields_point(measured_local.x + 10.0, measured_local.y + 10.0)
        }));
    }

    #[test]
    fn code_more_menu_tracks_active_note_camera_and_touch_clipped_trigger() {
        // 1. Edgeless Active Note: follows pan + zoom and auto-closes on Active Note exit.
        let mut doc = DocState::new("active-note-more-menu", 61).unwrap();
        doc.workspace
            .create_page(HOME_PAGE_ID, "Active Note Menu", 1)
            .unwrap();
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Active Note Menu".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.structural_edit(100, |page| {
            page.add_block(
                "note-1",
                BlockSpec::Note {
                    xywh: Some("[0,0,640,480]".into()),
                },
                Some("root"),
                None,
                100,
            )?;
            page.add_block(
                "code-1",
                BlockSpec::Code {
                    language: Some("rust".into()),
                    text: "fn main() {}".into(),
                    caption: String::new(),
                },
                Some("note-1"),
                None,
                100,
            )?;
            Ok(())
        })
        .unwrap();

        let edgeless = open_with_options(
            1280,
            800,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                mode: PlaygroundMode::Edgeless,
                ..Default::default()
            },
        );
        edgeless.app.update(|cx| {
            edgeless
                .window
                .update(cx, |v, _, cx| {
                    v.set_document(doc, cx);
                    v.set_edgeless_camera(-120.0, -80.0, 1.0, cx);
                })
                .unwrap();
        });
        let _ = edgeless.frame();
        edgeless.app.update(|cx| {
            edgeless
                .window
                .update(cx, |v, w, cx| {
                    assert!(v.edgeless_begin_inline_edit("note-1", w, cx));
                })
                .unwrap();
        });
        let _ = edgeless.frame();
        // Hover code block inside Active Note to mount `.toolbar.more`.
        let hover_pt = edgeless.view(|v, _| {
            let (_, layout, transform) = v.active_overlay_target().unwrap();
            let rect = transform
                .unwrap()
                .rect_to_screen(&layout.block("code-1").unwrap().rect());
            (rect.x + 30.0, rect.y + 30.0)
        });
        edgeless.pointer(hover_pt.0, hover_pt.1, false);
        let f_hover = edgeless.frame();
        edgeless.click(&f_hover, "page.block.code-1.toolbar.more");
        let f_open = edgeless.frame();
        let more_0 = element(&f_open, "page.block.code-1.toolbar.more").bounds;
        let menu_0 = element(&f_open, "overlay.code_more_menu").bounds;
        assert!(
            ((menu_0.x + menu_0.width) - (more_0.x + more_0.width)).abs() <= 1.0,
            "Active Note initial: menu right {} vs trigger right {}",
            menu_0.x + menu_0.width,
            more_0.x + more_0.width
        );

        // Pan & zoom Active Note camera: menu follows without drift.
        for (pan_x, pan_y, zoom) in [(-40.0_f32, -20.0_f32, 1.35_f32), (-200.0, -100.0, 0.7)] {
            edgeless.view(|v, cx| {
                v.set_edgeless_camera(pan_x, pan_y, zoom, cx);
            });
            let f_cam = edgeless.frame();
            let more_c = element(&f_cam, "page.block.code-1.toolbar.more").bounds;
            let menu_c = element(&f_cam, "overlay.code_more_menu").bounds;
            assert!(
                ((menu_c.x + menu_c.width) - (more_c.x + more_c.width)).abs() <= 1.0,
                "Active Note camera ({pan_x},{pan_y}@{zoom}): menu right {} drifted from trigger right {}",
                menu_c.x + menu_c.width,
                more_c.x + more_c.width
            );
        }

        // Exiting Active Note automatically closes menu and clears shield.
        edgeless.app.update(|cx| {
            edgeless
                .window
                .update(cx, |v, w, cx| {
                    v.edgeless_commit_inline_edit(w, cx);
                })
                .unwrap();
        });
        let f_exited = edgeless.frame();
        assert!(!f_exited.elements.contains_key("overlay.code_more_menu"));
        assert!(edgeless.view(|v, _| v.overlays().code_more_menu().is_none()));
        assert!(
            !edgeless.view(|v, _| { v.overlays().shields_point(menu_0.x + 10.0, menu_0.y + 10.0) })
        );

        // 2. Touch docked toolbar: anchors to real clipped ⋮ button, tracks width change,
        //    and auto-closes with zero ghost shield when the touch toolbar unmounts.
        let phone = open_with_options(
            390,
            800,
            PlaygroundOptions {
                form_factor: FormFactor::Phone,
                ..Default::default()
            },
        );
        scroll_code_into_view(&phone, "showcase-code");
        phone.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
            block_id: "showcase-code".into(),
            start_utf16: 0,
            end_utf16: 0,
        })));
        let f_bar = phone.frame();
        let more_390 = element(&f_bar, "page.block.showcase-code.more").bounds;
        phone.click(&f_bar, "page.block.showcase-code.more");
        let f_menu = phone.frame();
        let menu_390 = element(&f_menu, "overlay.code_more_menu").bounds;
        assert!(
            menu_390.y + menu_390.height <= more_390.y,
            "touch menu must open above docked ⋮ trigger"
        );
        assert!(
            ((menu_390.x + menu_390.width) - (more_390.x + more_390.width)).abs() <= 1.0,
            "touch menu right {} must align with ⋮ right {}",
            menu_390.x + menu_390.width,
            more_390.x + more_390.width
        );

        // Resize phone viewport: menu tracks the moved docked ⋮ button on the next frame.
        ui::PlatformWindow::resize(&mut phone.headless.clone(), size(px(430.0), px(800.0)));
        phone.platform.run_until_parked();
        let f_wide = phone.frame();
        let more_430 = element(&f_wide, "page.block.showcase-code.more").bounds;
        let menu_430 = element(&f_wide, "overlay.code_more_menu").bounds;
        assert!(
            (more_430.x - more_390.x).abs() > 10.0,
            "resizing 390->430 must shift docked ⋮ trigger"
        );
        assert!(
            ((menu_430.x + menu_430.width) - (more_430.x + more_430.width)).abs() <= 1.0,
            "resized touch menu right {} drifted from ⋮ right {}",
            menu_430.x + menu_430.width,
            more_430.x + more_430.width
        );

        // Unmounting touch toolbar (blur focus) auto-closes menu and clears shield.
        phone.overlay(OverlayEvent::SetSelection(None));
        let f_unmounted = phone.frame();
        assert!(!f_unmounted.elements.contains_key("overlay.code_more_menu"));
        assert!(phone.view(|v, _| v.overlays().code_more_menu().is_none()));
        assert!(!phone.view(|v, _| {
            v.overlays()
                .shields_point(menu_430.x + 10.0, menu_430.y + 10.0)
        }));
    }

    #[test]
    fn code_more_menu_tracks_narrow_active_note_with_host_actions_and_closes_when_clipped() {
        let mut doc = DocState::new("active-note-narrow-host", 62).unwrap();
        doc.workspace
            .create_page(HOME_PAGE_ID, "Narrow Active Note", 1)
            .unwrap();
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Narrow Active Note".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.structural_edit(100, |page| {
            // Narrow note (`260 px` wide) at low zoom (`0.45`) produces a code block narrower
            // than the `120 px` base toolbar width while 2 host buttons widen `right_actions`
            // to 5 buttons (`156 px`).
            page.add_block(
                "note-1",
                BlockSpec::Note {
                    xywh: Some("[0,0,260,300]".into()),
                },
                Some("root"),
                None,
                100,
            )?;
            page.add_block(
                "code-1",
                BlockSpec::Code {
                    language: Some("rust".into()),
                    text: "fn main() {}".into(),
                    caption: String::new(),
                },
                Some("note-1"),
                None,
                100,
            )?;
            Ok(())
        })
        .unwrap();

        let session = open_with_options(
            1280,
            800,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                mode: PlaygroundMode::Edgeless,
                ..Default::default()
            },
        );
        let host_actions = crate::HostActions {
            code_block_toolbar: vec![
                crate::HostAction {
                    id: "host-format",
                    label: "Format",
                    description: "",
                    group: "Host",
                    icon: "WrapIcon",
                    keywords: &[],
                    ..crate::HostAction::default()
                },
                crate::HostAction {
                    id: "host-inspect",
                    label: "Inspect",
                    description: "",
                    group: "Host",
                    icon: "NumberedListIcon",
                    keywords: &[],
                    ..crate::HostAction::default()
                },
            ],
            ..Default::default()
        };
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| {
                    v.set_document(doc, cx);
                    v.set_host_actions(host_actions, Some(std::rc::Rc::new(|_, _| {})));
                    v.set_edgeless_camera(-240.0, -140.0, 0.45, cx);
                })
                .unwrap();
        });
        let _ = session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    assert!(v.edgeless_begin_inline_edit("note-1", w, cx));
                })
                .unwrap();
        });
        let _ = session.frame();

        let code_screen = session.view(|v, _| {
            let (_, layout, transform) = v.active_overlay_target().unwrap();
            transform
                .unwrap()
                .rect_to_screen(&layout.block("code-1").unwrap().rect())
        });
        assert!(
            code_screen.w <= 120.0,
            "narrow Active Note code block must be <= 120px at low zoom, got {}",
            code_screen.w
        );
        session.pointer(code_screen.x + 12.0, code_screen.y + 12.0, false);
        let f_hover = session.frame();
        let toolbar = element(&f_hover, "page.block.code-1.toolbar").bounds;
        let more = element(&f_hover, "page.block.code-1.toolbar.more").bounds;
        assert!(
            more.x >= toolbar.x - 0.5 && more.x + more.width <= toolbar.x + toolbar.width + 0.5,
            "Active Note ⋮ button {more:?} must stay inside toolbar {toolbar:?} with 2 host actions"
        );

        session.click(&f_hover, "page.block.code-1.toolbar.more");
        let f_open = session.frame();
        let more_open = element(&f_open, "page.block.code-1.toolbar.more").bounds;
        let menu_open = element(&f_open, "overlay.code_more_menu").bounds;
        assert!(
            ((menu_open.x + menu_open.width) - (more_open.x + more_open.width)).abs() <= 1.0,
            "narrow Active Note menu right {} must align with rendered ⋮ right {}",
            menu_open.x + menu_open.width,
            more_open.x + more_open.width
        );
        assert!(session.view(|v, _| {
            v.overlays().shields_point(
                menu_open.x + menu_open.width * 0.5,
                menu_open.y + menu_open.height * 0.5,
            )
        }));

        // 1. Shrink viewport narrower than the 5 right_actions buttons so `bar.overflow_hidden()`
        //    clips `⋮` out of the visible bar: menu must hide and release `shields_point`.
        ui::PlatformWindow::resize(&mut session.headless.clone(), size(px(120.0), px(800.0)));
        session.platform.run_until_parked();
        let f_bar_clipped = session.frame();
        assert!(
            !f_bar_clipped
                .elements
                .contains_key("overlay.code_more_menu"),
            "menu must not render once narrow toolbar clips ⋮ out of view"
        );
        assert!(session.view(|v, _| v.overlays().code_more_menu().is_none()));
        assert!(!session.view(|v, _| {
            v.overlays().shields_point(
                menu_open.x + menu_open.width * 0.5,
                menu_open.y + menu_open.height * 0.5,
            )
        }));

        // 2. Restore viewport, reopen menu, then pan/zoom the Active Note off-screen: menu must
        //    close and release `shields_point`.
        ui::PlatformWindow::resize(&mut session.headless.clone(), size(px(1280.0), px(800.0)));
        session.platform.run_until_parked();
        let f_restored = session.frame();
        assert!(
            !f_restored.elements.contains_key("overlay.code_more_menu"),
            "dismissed menu must not reappear when viewport widens back"
        );
        session.overlay(OverlayEvent::ToggleCodeMoreMenu("code-1".into()));
        let f_reopen = session.frame();
        let menu_reopen = element(&f_reopen, "overlay.code_more_menu").bounds;
        assert!(session.view(|v, _| {
            v.overlays().shields_point(
                menu_reopen.x + menu_reopen.width * 0.5,
                menu_reopen.y + menu_reopen.height * 0.5,
            )
        }));

        session.view(|v, cx| {
            v.set_edgeless_camera(2000.0, 2000.0, 0.45, cx);
        });
        let f_panned_out = session.frame();
        assert!(
            !f_panned_out.elements.contains_key("overlay.code_more_menu"),
            "menu must close once Active Note pans out of viewport"
        );
        assert!(session.view(|v, _| v.overlays().code_more_menu().is_none()));
        assert!(!session.view(|v, _| {
            v.overlays().shields_point(
                menu_reopen.x + menu_reopen.width * 0.5,
                menu_reopen.y + menu_reopen.height * 0.5,
            )
        }));
    }

    #[test]
    fn code_more_menu_survives_second_active_note_code_toolbar_in_same_note() {
        let mut doc = DocState::new("active-note-two-code-blocks", 63).unwrap();
        doc.workspace
            .create_page(HOME_PAGE_ID, "Two Code Blocks", 1)
            .unwrap();
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Two Code Blocks".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.structural_edit(100, |page| {
            page.add_block(
                "note-1",
                BlockSpec::Note {
                    xywh: Some("[0,0,640,560]".into()),
                },
                Some("root"),
                None,
                100,
            )?;
            for (id, body) in [("code-1", "fn first() {}"), ("code-2", "fn second() {}")] {
                page.add_block(
                    id,
                    BlockSpec::Code {
                        language: Some("rust".into()),
                        text: body.into(),
                        caption: String::new(),
                    },
                    Some("note-1"),
                    None,
                    100,
                )?;
            }
            Ok(())
        })
        .unwrap();

        let session = open_with_options(
            1280,
            800,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                mode: PlaygroundMode::Edgeless,
                ..Default::default()
            },
        );
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| {
                    v.set_document(doc, cx);
                    v.set_edgeless_camera(-120.0, -80.0, 1.0, cx);
                })
                .unwrap();
        });
        let _ = session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    assert!(v.edgeless_begin_inline_edit("note-1", w, cx));
                })
                .unwrap();
        });
        let _ = session.frame();

        // Focus `code-2` so its Active Note code toolbar stays mounted after `code-1` in the
        // same frame, then hover `code-1` and click `code-1`'s `⋮` trigger.
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
            block_id: "code-2".into(),
            start_utf16: 0,
            end_utf16: 0,
        })));
        let _ = session.frame();
        let (code1_pt, code2_pt) = session.view(|v, _| {
            let (_, layout, transform) = v.active_overlay_target().unwrap();
            let t = transform.unwrap();
            let r1 = t.rect_to_screen(&layout.block("code-1").unwrap().rect());
            let r2 = t.rect_to_screen(&layout.block("code-2").unwrap().rect());
            ((r1.x + 30.0, r1.y + 30.0), (r2.x + 30.0, r2.y + 30.0))
        });
        session.pointer(code1_pt.0, code1_pt.1, false);
        let f_hover = session.frame();
        assert!(
            f_hover
                .elements
                .contains_key("page.block.code-2.toolbar.more"),
            "focused code-2 toolbar must be mounted alongside hovered code-1"
        );
        session.click(&f_hover, "page.block.code-1.toolbar.more");
        let f_open = session.frame();
        assert!(
            f_open
                .elements
                .contains_key("page.block.code-2.toolbar.more"),
            "focused code-2 toolbar must remain mounted after opening code-1 menu"
        );
        let more_1 = element(&f_open, "page.block.code-1.toolbar.more").bounds;
        let menu_1 = element(&f_open, "overlay.code_more_menu").bounds;
        assert_eq!(
            session.view(|v, _| {
                v.overlays()
                    .code_more_menu()
                    .map(|menu| menu.block_id.clone())
            }),
            Some("code-1".to_string())
        );
        assert!(
            ((menu_1.x + menu_1.width) - (more_1.x + more_1.width)).abs() <= 1.0,
            "code-1 menu right {} must align with code-1 trigger right {}",
            menu_1.x + menu_1.width,
            more_1.x + more_1.width
        );

        // Moving hover onto `code-2` while `code-1`'s menu is open must also not dismiss it.
        session.pointer(code2_pt.0, code2_pt.1, false);
        let f_hover_second = session.frame();
        let more_1_after = element(&f_hover_second, "page.block.code-1.toolbar.more").bounds;
        let menu_1_after = element(&f_hover_second, "overlay.code_more_menu").bounds;
        assert!(
            ((menu_1_after.x + menu_1_after.width) - (more_1_after.x + more_1_after.width)).abs()
                <= 1.0,
            "hovering code-2 must keep code-1 menu aligned: {} vs {}",
            menu_1_after.x + menu_1_after.width,
            more_1_after.x + more_1_after.width
        );
    }

    #[test]
    fn touch_code_toolbar_renders_host_action_at_360pt_with_44pt_target_and_dispatches_real_click()
    {
        use crate::{HostAction, HostActionEvent, HostActionSurface, HostActions};
        use std::cell::RefCell;
        use std::rc::Rc;

        let session = open_with_options(
            360,
            780,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                form_factor: blocksuite_editor::block_flow::FormFactor::Phone,
                pointer_kind: crate::PointerKind::Touch,
                ..Default::default()
            },
        );
        let events: Rc<RefCell<Vec<HostActionEvent>>> = Rc::default();
        let events_sink = events.clone();
        let host_action = HostAction {
            id: "contrib.sample_code_action",
            label: "Sample",
            description: "Sample code action",
            group: "Sample",
            icon: "EditIcon",
            keywords: &[],
            show_label: true,
            accent: false,
            icon_svg: None,
        };
        let long_action = HostAction {
            id: "contrib.sample_long_code_action",
            label: "Sample Contribution Action With A Very Long Localized Label",
            description: "Sample long code action",
            group: "Sample",
            icon: "EditIcon",
            keywords: &[],
            show_label: true,
            accent: false,
            icon_svg: None,
        };
        session.view(|view, cx| {
            view.set_host_actions(
                HostActions {
                    code_block_toolbar: vec![host_action, long_action],
                    ..Default::default()
                },
                Some(Rc::new(move |event, _| {
                    events_sink.borrow_mut().push(event);
                })),
            );
            cx.notify();
        });
        scroll_code_into_view(&session, "showcase-code");
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
            block_id: "showcase-code".into(),
            start_utf16: 0,
            end_utf16: 0,
        })));
        let frame = session.frame();

        let action_id = "page.block.showcase-code.toolbar.contrib.sample_code_action";
        let long_action_id = "page.block.showcase-code.toolbar.contrib.sample_long_code_action";
        let action_bounds = element(&frame, action_id).bounds;
        let long_bounds = element(&frame, long_action_id).bounds;
        let del_bounds = element(&frame, "page.block.showcase-code.delete").bounds;
        let more_bounds = element(&frame, "page.block.showcase-code.more").bounds;
        assert!(
            action_bounds.width >= 44.0 && action_bounds.height >= 44.0,
            "touch code toolbar host action target must be >= 44pt, got {:?}",
            action_bounds
        );
        assert!(
            long_bounds.width >= 44.0
                && long_bounds.width <= 140.0
                && long_bounds.height >= 44.0
                && long_bounds.x + long_bounds.width <= del_bounds.x,
            "long-label touch host action must be capped and remain fully clickable at 360pt, got {:?} vs delete {:?}",
            long_bounds,
            del_bounds
        );
        assert!(
            del_bounds.width >= 44.0
                && del_bounds.height >= 44.0
                && more_bounds.width >= 44.0
                && more_bounds.height >= 44.0,
            "pinned Delete and More targets must remain >= 44pt"
        );

        session.click(&frame, action_id);
        session.platform.run_until_parked();
        session.click(&frame, long_action_id);
        session.platform.run_until_parked();
        let recorded = events.borrow();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].id, "contrib.sample_code_action");
        assert_eq!(recorded[0].surface, HostActionSurface::CodeBlockToolbar);
        assert_eq!(recorded[0].block_id.as_deref(), Some("showcase-code"));
        assert_eq!(recorded[1].id, "contrib.sample_long_code_action");
        assert_eq!(recorded[1].surface, HostActionSurface::CodeBlockToolbar);
        assert_eq!(recorded[1].block_id.as_deref(), Some("showcase-code"));
        drop(recorded);

        // Read-only pages must hide host code toolbar actions on touch too.
        session.view(|view, cx| {
            view.set_page_readonly(true, cx);
            cx.notify();
        });
        let ro_frame = session.frame();
        assert!(
            !ro_frame.elements.contains_key(action_id),
            "read-only page must not render host code toolbar actions"
        );
    }

    #[test]
    fn code_toolbar_pins_on_single_code_block_selection_and_ignores_multi_or_non_code_selection() {
        let session = open(1280, 1400, PlaygroundTheme::Light);
        let code_id = "showcase-code";
        let idle = session.frame();
        assert!(
            !idle
                .elements
                .contains_key(&format!("page.block.{code_id}.toolbar")),
            "code block at rest must not show toolbar"
        );

        // Hover code block to reveal its drag handle, then click the drag handle to select it.
        let code_bounds = element(&idle, &format!("page.block.{code_id}")).bounds;
        session.pointer(code_bounds.x + 20.0, code_bounds.y + 20.0, false);
        let hovered = session.settle();
        assert!(hovered.elements.contains_key("overlay.drag_handle"));
        session.click(&hovered, "overlay.drag_handle");

        // Move the pointer away. The toolbar must stay visible after the leave delay and fade.
        session.pointer(4.0, 4.0, false);
        session.platform.advance_clock(Duration::from_millis(
            (CODE_TOOLBAR_LEAVE_DELAY_MS + CODE_TOOLBAR_FADE_MS) as u64 + 50,
        ));
        let pinned = session.settle();
        for suffix in [
            "toolbar",
            "language",
            "copy",
            "collapse",
            "caption_btn",
            "more",
        ] {
            assert!(
                pinned
                    .elements
                    .contains_key(&format!("page.block.{code_id}.{suffix}")),
                "selected desktop code block must pin .{suffix}"
            );
        }

        // Clicking More while pinned still opens the menu cleanly.
        session.click(&pinned, &format!("page.block.{code_id}.more"));
        let menu_open = session.settle();
        assert!(menu_open.elements.contains_key("overlay.code_more_menu"));
        session.overlay(OverlayEvent::CloseCodeMoreMenu);
        let _ = session.settle();

        // Multi-block selection including the code block must NOT pin the code toolbar.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, w, cx| {
                    view.set_block_selection(
                        vec![code_id.to_string(), "showcase-intro".to_string()],
                        false,
                        w,
                        cx,
                    );
                })
                .unwrap();
        });
        let _ = session.settle();
        session.platform.advance_clock(Duration::from_millis(
            (CODE_TOOLBAR_LEAVE_DELAY_MS + CODE_TOOLBAR_FADE_MS) as u64 + 50,
        ));
        let multi = session.settle();
        assert!(
            !multi
                .elements
                .contains_key(&format!("page.block.{code_id}.toolbar")),
            "multi-block selection must not pin code toolbar"
        );

        // Non-code single block selection must NOT pin the code toolbar.
        session.overlay(OverlayEvent::SelectBlock("showcase-intro".into()));
        let _ = session.settle();
        session.platform.advance_clock(Duration::from_millis(
            (CODE_TOOLBAR_LEAVE_DELAY_MS + CODE_TOOLBAR_FADE_MS) as u64 + 50,
        ));
        let non_code = session.settle();
        assert!(
            !non_code
                .elements
                .contains_key(&format!("page.block.{code_id}.toolbar")),
            "non-code block selection must not pin code toolbar"
        );

        // Re-selecting the code block pins it again, and a second drag-handle click clears it.
        session.overlay(OverlayEvent::SelectBlock(code_id.into()));
        let repinned = session.settle();
        assert!(
            repinned
                .elements
                .contains_key(&format!("page.block.{code_id}.toolbar"))
        );
        session.pointer(code_bounds.x + 20.0, code_bounds.y + 20.0, false);
        let with_handle = session.settle();
        session.click(&with_handle, "overlay.drag_handle");
        session.pointer(4.0, 4.0, false);
        let _ = session.settle();
        session.platform.advance_clock(Duration::from_millis(
            (CODE_TOOLBAR_LEAVE_DELAY_MS + CODE_TOOLBAR_FADE_MS) as u64 + 50,
        ));
        let cleared = session.settle();
        assert!(
            !cleared
                .elements
                .contains_key(&format!("page.block.{code_id}.toolbar")),
            "second drag-handle click must clear selection and unpin code toolbar"
        );
    }

    #[test]
    fn desktop_code_toolbar_tooltips_show_on_hover_and_clear_on_submenu_leave_and_touch() {
        let session = open(1280, 900, PlaygroundTheme::Light);
        let code_id = "showcase-code";
        session.view(|v, cx| {
            let y = v.flow_layout().unwrap().block(code_id).unwrap().y;
            v.scroll_y = (y - 140.0).max(0.0);
            cx.notify();
        });
        let initial = session.settle();
        let code_bounds = element(&initial, &format!("page.block.{code_id}")).bounds;

        // Hover code block to reveal the desktop hover toolbar.
        session.pointer(code_bounds.x + 24.0, code_bounds.y + 24.0, false);
        session
            .platform
            .advance_clock(Duration::from_millis(CODE_TOOLBAR_FADE_MS as u64 + 20));
        let bar_frame = session.settle();

        let hover_btn = |frame: &ui::FrameSnapshot, suffix: &str| {
            let b = element(frame, &format!("page.block.{code_id}.{suffix}")).bounds;
            session.pointer(b.x + b.width * 0.5, b.y + b.height * 0.5, false);
            session.settle()
        };

        // 1. Copy code / Collapse code / Caption / More tooltips.
        for (suffix, expected) in [
            ("copy", "Copy code"),
            ("collapse", "Collapse code"),
            ("caption_btn", "Caption"),
            ("more", "More"),
        ] {
            let f = hover_btn(&bar_frame, suffix);
            assert_eq!(
                element(&f, "overlay.toolbar_tooltip").text.as_deref(),
                Some(expected),
                "hovering {suffix} must show tooltip {expected:?}"
            );
        }

        // 2. Collapsing switches the fold button tooltip to "Expand code".
        session.click(&bar_frame, &format!("page.block.{code_id}.collapse"));
        let collapsed_frame = session.settle();
        assert!(
            !collapsed_frame
                .elements
                .contains_key("overlay.toolbar_tooltip"),
            "clicking Collapse must clear tooltip immediately"
        );
        let expand_hovered = hover_btn(&collapsed_frame, "collapse");
        assert_eq!(
            element(&expand_hovered, "overlay.toolbar_tooltip")
                .text
                .as_deref(),
            Some("Expand code")
        );
        session.click(&collapsed_frame, &format!("page.block.{code_id}.collapse"));
        let _ = session.settle();

        // 3. Opening More menu clears tooltip and suppresses re-showing while open.
        let more_hovered = hover_btn(&bar_frame, "more");
        assert_eq!(
            element(&more_hovered, "overlay.toolbar_tooltip")
                .text
                .as_deref(),
            Some("More")
        );
        session.click(&bar_frame, &format!("page.block.{code_id}.more"));
        let more_open = session.settle();
        assert!(
            !more_open.elements.contains_key("overlay.toolbar_tooltip"),
            "opening More menu must clear tooltip"
        );
        let more_rehovered = hover_btn(&bar_frame, "more");
        assert!(
            !more_rehovered
                .elements
                .contains_key("overlay.toolbar_tooltip"),
            "More menu open must suppress tooltip"
        );
        // Close More menu.
        session.click(&bar_frame, &format!("page.block.{code_id}.more"));
        let _ = session.settle();

        // 4. Opening Language picker clears tooltip and suppresses while open.
        let copy_hovered = hover_btn(&bar_frame, "copy");
        assert_eq!(
            element(&copy_hovered, "overlay.toolbar_tooltip")
                .text
                .as_deref(),
            Some("Copy code")
        );
        session.overlay(OverlayEvent::OpenCodeLangPicker(code_id.into()));
        let lang_open = session.settle();
        assert!(
            !lang_open.elements.contains_key("overlay.toolbar_tooltip"),
            "opening language picker must clear tooltip"
        );
        session.overlay(OverlayEvent::CloseCodeLangPicker);
        let _ = session.settle();

        // 5. Moving pointer away clears tooltip without residue.
        let cap_hovered = hover_btn(&bar_frame, "caption_btn");
        assert!(cap_hovered.elements.contains_key("overlay.toolbar_tooltip"));
        session.pointer(4.0, 4.0, false);
        let left = session.settle();
        assert!(
            !left.elements.contains_key("overlay.toolbar_tooltip"),
            "leaving toolbar button must clear tooltip"
        );

        // 6. Touch form factor never renders hover tooltips.
        let touch = open_with_options(
            390,
            844,
            PlaygroundOptions {
                form_factor: FormFactor::Phone,
                ..PlaygroundOptions::default()
            },
        );
        touch.overlay(OverlayEvent::SelectBlock(code_id.into()));
        let touch_frame = touch.settle();
        assert!(
            !touch_frame.elements.contains_key("overlay.toolbar_tooltip"),
            "touch mode must not show hover tooltip"
        );
    }

    #[test]
    fn desktop_code_toolbar_tooltips_work_in_rtl_and_narrow_preview_blocks() {
        let code_id = "showcase-code";

        // 1. RTL layout: Taffy mirrors right_group to bar_rect.x; all 4 buttons must show tooltips.
        let rtl = open(1280, 900, PlaygroundTheme::Light);
        rtl.app.update(|cx| {
            rtl.window
                .update(cx, |_, window, _| {
                    window.set_root_layout_direction(ui::Direction::Rtl);
                })
                .expect("set rtl");
        });
        rtl.view(|v, cx| {
            let y = v.flow_layout().unwrap().block(code_id).unwrap().y;
            v.scroll_y = (y - 120.0).max(0.0);
            cx.notify();
        });
        let initial = rtl.settle();
        let code_bounds = element(&initial, &format!("page.block.{code_id}")).bounds;
        rtl.pointer(code_bounds.x + 24.0, code_bounds.y + 24.0, false);
        rtl.platform
            .advance_clock(Duration::from_millis(CODE_TOOLBAR_FADE_MS as u64 + 20));
        let bar_frame = rtl.settle();

        for (suffix, expected) in [
            ("copy", "Copy code"),
            ("collapse", "Collapse code"),
            ("caption_btn", "Caption"),
            ("more", "More"),
        ] {
            let b = element(&bar_frame, &format!("page.block.{code_id}.{suffix}")).bounds;
            let px_x = b.x + b.width * 0.5;
            let px_y = b.y + b.height * 0.5;
            rtl.pointer(px_x, px_y, false);
            let frame = rtl.settle();
            let tip = frame
                .elements
                .get("overlay.toolbar_tooltip")
                .unwrap_or_else(|| panic!("RTL hover on `{suffix}` must show tooltip"));
            assert_eq!(tip.text.as_deref(), Some(expected), "RTL {suffix}");
            assert!(
                tip.bounds.y + tip.bounds.height <= b.y - 4.0,
                "RTL {suffix}: tooltip {:?} must sit >=4px above button {b:?}",
                tip.bounds
            );
        }

        // 2. Narrow viewport + HTML [Code | Preview] toggle: right_group buttons still show tooltips.
        let narrow = open(360, 900, PlaygroundTheme::Light);
        narrow.overlay(OverlayEvent::SetCodeLanguage {
            block_id: code_id.into(),
            language: "html".into(),
        });
        narrow.view(|v, cx| {
            let y = v.flow_layout().unwrap().block(code_id).unwrap().y;
            v.scroll_y = (y - 120.0).max(0.0);
            cx.notify();
        });
        let initial_narrow = narrow.settle();
        let narrow_code = element(&initial_narrow, &format!("page.block.{code_id}")).bounds;
        narrow.pointer(narrow_code.x + 24.0, narrow_code.y + 24.0, false);
        narrow
            .platform
            .advance_clock(Duration::from_millis(CODE_TOOLBAR_FADE_MS as u64 + 20));
        let narrow_bar = narrow.settle();
        let more_b = element(&narrow_bar, &format!("page.block.{code_id}.more")).bounds;
        narrow.pointer(
            more_b.x + more_b.width * 0.5,
            more_b.y + more_b.height * 0.5,
            false,
        );
        let narrow_tip_frame = narrow.settle();
        let narrow_tip = narrow_tip_frame
            .elements
            .get("overlay.toolbar_tooltip")
            .expect("narrow HTML preview block `more` button must show tooltip");
        assert_eq!(narrow_tip.text.as_deref(), Some("More"));
        assert!(
            narrow_tip.bounds.y + narrow_tip.bounds.height <= more_b.y - 4.0,
            "narrow tooltip {:?} must sit >=4px above button {more_b:?}",
            narrow_tip.bounds
        );
    }

    #[test]
    fn desktop_code_toolbar_copied_tooltip_clears_when_copy_timer_expires() {
        let code_id = "showcase-code";
        let session = open(1280, 900, PlaygroundTheme::Light);
        session.view(|v, cx| {
            let y = v.flow_layout().unwrap().block(code_id).unwrap().y;
            v.scroll_y = (y - 120.0).max(0.0);
            cx.notify();
        });
        let initial = session.settle();
        let code_bounds = element(&initial, &format!("page.block.{code_id}")).bounds;
        session.pointer(code_bounds.x + 24.0, code_bounds.y + 24.0, false);
        session
            .platform
            .advance_clock(Duration::from_millis(CODE_TOOLBAR_FADE_MS as u64 + 20));
        let bar_frame = session.settle();
        let copy_b = element(&bar_frame, &format!("page.block.{code_id}.copy")).bounds;
        let cx_pt = copy_b.x + copy_b.width * 0.5;
        let cy_pt = copy_b.y + copy_b.height * 0.5;

        session.click(&bar_frame, &format!("page.block.{code_id}.copy"));
        let _ = session.settle();
        session.pointer(cx_pt, cy_pt, false);
        let copied_frame = session.settle();
        assert_eq!(
            element(&copied_frame, "overlay.toolbar_tooltip")
                .text
                .as_deref(),
            Some("Copied")
        );

        // Advance past the 1500 ms copied feedback timeout: stale "Copied" tooltip must clear.
        session.platform.advance_clock(Duration::from_millis(1600));
        let expired_frame = session.settle();
        assert!(
            !expired_frame
                .elements
                .contains_key("overlay.toolbar_tooltip"),
            "stale Copied tooltip must clear once copied timer expires"
        );

        // Re-hovering shows "Copy code" again.
        session.pointer(cx_pt + 1.0, cy_pt, false);
        let refreshed_frame = session.settle();
        assert_eq!(
            element(&refreshed_frame, "overlay.toolbar_tooltip")
                .text
                .as_deref(),
            Some("Copy code")
        );
    }

    #[test]
    fn active_note_code_toolbar_tooltips_cover_hover_menus_readonly_touch_and_copied_expiry() {
        for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
            let mut doc = DocState::new("active-note-code-tooltips", 71).unwrap();
            doc.workspace
                .create_page(HOME_PAGE_ID, "Active Note Code Tooltips", 1)
                .unwrap();
            let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Active Note Code Tooltips".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.structural_edit(100, |page| {
                page.add_block(
                    "note-1",
                    BlockSpec::Note {
                        xywh: Some("[0,0,640,420]".into()),
                    },
                    Some("root"),
                    None,
                    100,
                )?;
                page.add_block(
                    "code-1",
                    BlockSpec::Code {
                        language: Some("rust".into()),
                        text: "fn hello() {\n    println!(\"hi\");\n}".into(),
                        caption: String::new(),
                    },
                    Some("note-1"),
                    None,
                    100,
                )?;
                Ok(())
            })
            .unwrap();

            let session = open_with_options(
                1280,
                800,
                PlaygroundOptions {
                    theme,
                    mode: PlaygroundMode::Edgeless,
                    ..Default::default()
                },
            );
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, cx| {
                        v.set_document(doc, cx);
                        v.set_edgeless_camera(-120.0, -80.0, 0.85, cx);
                    })
                    .unwrap();
            });
            let _ = session.settle();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        assert!(v.edgeless_begin_inline_edit("note-1", w, cx));
                    })
                    .unwrap();
            });
            let _ = session.settle();

            let code_pt = session.view(|v, _| {
                let (_, layout, transform) = v.active_overlay_target().unwrap();
                let r = transform
                    .unwrap()
                    .rect_to_screen(&layout.block("code-1").unwrap().rect());
                (r.x + 30.0, r.y + 30.0)
            });
            session.pointer(code_pt.0, code_pt.1, false);
            let bar_frame = session.settle();

            let hover_btn = |frame: &ui::FrameSnapshot, id: &str| {
                let b = element(frame, id).bounds;
                session.pointer(b.x + b.width * 0.5, b.y + b.height * 0.5, false);
                session.settle()
            };

            // 1. Desktop hover on Copy code / Caption / More buttons shows localized tooltips inside viewport.
            for (id, expected) in [
                ("page.block.code-1.toolbar.copy", "Copy code"),
                ("page.block.code-1.toolbar.caption_btn", "Caption"),
                ("page.block.code-1.toolbar.more", "More"),
            ] {
                let f = hover_btn(&bar_frame, id);
                let tip = element(&f, "overlay.toolbar_tooltip");
                assert_eq!(tip.text.as_deref(), Some(expected), "{theme:?} {id}");
                assert!(
                    tip.bounds.x >= 0.0
                        && tip.bounds.y >= 0.0
                        && tip.bounds.x + tip.bounds.width <= 1280.0
                        && tip.bounds.y + tip.bounds.height <= 800.0,
                    "tooltip {:?} must stay within viewport",
                    tip.bounds
                );
            }

            if theme == PlaygroundTheme::Dark {
                continue;
            }

            // 2. Opening More menu clears tooltip and suppresses re-hover while open.
            let _ = hover_btn(&bar_frame, "page.block.code-1.toolbar.more");
            session.click(&bar_frame, "page.block.code-1.toolbar.more");
            let more_open = session.settle();
            assert!(more_open.elements.contains_key("overlay.code_more_menu"));
            assert!(!more_open.elements.contains_key("overlay.toolbar_tooltip"));
            let more_rehover = hover_btn(&bar_frame, "page.block.code-1.toolbar.more");
            assert!(more_rehover.elements.contains_key("overlay.code_more_menu"));
            assert!(
                !more_rehover
                    .elements
                    .contains_key("overlay.toolbar_tooltip")
            );
            session.click(&bar_frame, "page.block.code-1.toolbar.more");
            let _ = session.settle();

            // 3. Opening Lang picker clears tooltip and suppresses re-hover while open.
            let _ = hover_btn(&bar_frame, "page.block.code-1.toolbar.copy");
            session.click(&bar_frame, "page.block.code-1.toolbar.language");
            let lang_open = session.settle();
            assert!(lang_open.elements.contains_key("overlay.code_lang_picker"));
            assert!(!lang_open.elements.contains_key("overlay.toolbar_tooltip"));
            let lang_rehover = hover_btn(&bar_frame, "page.block.code-1.toolbar.copy");
            assert!(
                lang_rehover
                    .elements
                    .contains_key("overlay.code_lang_picker")
            );
            assert!(
                !lang_rehover
                    .elements
                    .contains_key("overlay.toolbar_tooltip")
            );
            session.overlay(OverlayEvent::CloseCodeLangPicker);
            let _ = session.settle();

            // 4. Opening inline caption editor clears tooltip and suppresses re-hover while active.
            let _ = hover_btn(&bar_frame, "page.block.code-1.toolbar.caption_btn");
            session.click(&bar_frame, "page.block.code-1.toolbar.caption_btn");
            let cap_open = session.settle();
            assert!(session.view(|v, _| v.caption_editor.is_some()));
            assert!(!cap_open.elements.contains_key("overlay.toolbar_tooltip"));
            let cap_rehover = hover_btn(&bar_frame, "page.block.code-1.toolbar.copy");
            assert!(session.view(|v, _| v.caption_editor.is_some()));
            assert!(!cap_rehover.elements.contains_key("overlay.toolbar_tooltip"));
            session.key("escape");
            let _ = session.settle();

            // 4b. Opening right-click context menu clears tooltip and suppresses re-hover while open.
            let _ = hover_btn(&bar_frame, "page.block.code-1.toolbar.copy");
            session
                .headless
                .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                    button: ui::MouseButton::Right,
                    position: ui::point(ui::px(code_pt.0), ui::px(code_pt.1)),
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
            session
                .headless
                .dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                    button: ui::MouseButton::Right,
                    position: ui::point(ui::px(code_pt.0), ui::px(code_pt.1)),
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                }));
            let ctx_open = session.settle();
            assert!(ctx_open.elements.contains_key("overlay.context_menu"));
            assert!(!ctx_open.elements.contains_key("overlay.toolbar_tooltip"));
            let ctx_rehover = hover_btn(&bar_frame, "page.block.code-1.toolbar.copy");
            assert!(ctx_rehover.elements.contains_key("overlay.context_menu"));
            assert!(!ctx_rehover.elements.contains_key("overlay.toolbar_tooltip"));
            session.overlay(OverlayEvent::CloseContextMenu);
            let _ = session.settle();

            // 5. Copy -> "Copied" tooltip clears automatically when 1500ms timer expires.
            let copy_b = element(&bar_frame, "page.block.code-1.toolbar.copy").bounds;
            session.click(&bar_frame, "page.block.code-1.toolbar.copy");
            let _ = session.settle();
            session.pointer(
                copy_b.x + copy_b.width * 0.5,
                copy_b.y + copy_b.height * 0.5,
                false,
            );
            let copied_f = session.settle();
            assert_eq!(
                element(&copied_f, "overlay.toolbar_tooltip")
                    .text
                    .as_deref(),
                Some("Copied")
            );
            session.platform.advance_clock(Duration::from_millis(1600));
            let expired_f = session.settle();
            assert!(
                !expired_f.elements.contains_key("overlay.toolbar_tooltip"),
                "stale Copied tooltip in Active Note must clear on expiry"
            );

            // 6. Readonly mode still shows Copy tooltip while hiding edit buttons.
            session.view(|v, cx| {
                v.edgeless_readonly = true;
                cx.notify();
            });
            session.pointer(code_pt.0, code_pt.1, false);
            let ro_bar = session.settle();
            assert!(
                !ro_bar
                    .elements
                    .contains_key("page.block.code-1.toolbar.more")
            );
            assert!(
                !ro_bar
                    .elements
                    .contains_key("page.block.code-1.toolbar.caption_btn")
            );
            let ro_tip = hover_btn(&ro_bar, "page.block.code-1.toolbar.copy");
            assert_eq!(
                element(&ro_tip, "overlay.toolbar_tooltip").text.as_deref(),
                Some("Copy code")
            );

            // 7. Touch modality suppresses Active Note code toolbar tooltips.
            session.view(|v, cx| {
                v.pointer_kind = crate::PointerKind::Touch;
                cx.notify();
            });
            let touch_tip = hover_btn(&ro_bar, "page.block.code-1.toolbar.copy");
            assert!(
                !touch_tip.elements.contains_key("overlay.toolbar_tooltip"),
                "touch pointer must not show Active Note code toolbar tooltip"
            );
        }
    }

    #[test]
    fn inline_reference_popup_edit_button_tooltip_reads_edit_description() {
        use blocksuite_playground_doc::schema::ParagraphType;
        use y_octo::{AHashMap, Any, TextAttributes};

        for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
            let mut doc = DocState::new("ref-popup-tooltip", 72).unwrap();
            doc.workspace
                .create_page(HOME_PAGE_ID, "Ref Popup Tooltip", 1)
                .unwrap();
            doc.workspace
                .create_page("target-doc", "Design Doc", 2)
                .unwrap();
            let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Ref Popup Tooltip".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.structural_edit(100, |page| {
                page.add_block(
                    "note-1",
                    BlockSpec::Note {
                        xywh: Some("[0,0,640,360]".into()),
                    },
                    Some("root"),
                    None,
                    100,
                )?;
                page.add_block(
                    "p-ref",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "See  now".into(),
                    },
                    Some("note-1"),
                    None,
                    100,
                )?;
                let mut ref_obj = AHashMap::default();
                ref_obj.insert("type".into(), Any::String("LinkedPage".into()));
                ref_obj.insert("pageId".into(), Any::String("target-doc".into()));
                page.format_text(
                    "p-ref",
                    "prop:text",
                    4,
                    1,
                    TextAttributes::from([("reference".into(), Any::Object(Box::new(ref_obj)))]),
                    101,
                )?;
                Ok(())
            })
            .unwrap();

            let session = open_with_options(
                1280,
                800,
                PlaygroundOptions {
                    theme,
                    ..Default::default()
                },
            );
            session.view(|v, cx| {
                v.set_document(doc, cx);
            });
            let _ = session.settle();
            session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                "p-ref", 4,
            ))));
            let ref_frame = session.settle();
            let alias_b = element(&ref_frame, "overlay.link_popup.alias").bounds;
            session.pointer(
                alias_b.x + alias_b.width * 0.5,
                alias_b.y + alias_b.height * 0.5,
                false,
            );
            let tip_frame = session.settle();
            assert_eq!(
                element(&tip_frame, "overlay.toolbar_tooltip")
                    .text
                    .as_deref(),
                Some("Edit Description"),
                "{theme:?} inline reference edit button tooltip must read Edit Description"
            );
        }
    }
}
