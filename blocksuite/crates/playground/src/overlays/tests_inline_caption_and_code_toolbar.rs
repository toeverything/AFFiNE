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
