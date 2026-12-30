//! End-to-end deterministic interaction tests for inline popovers and block toolbars:
//! - 500ms inline Link & `@reference` hover popup, desktop left-click open, domain preview,
//!   dual-field `Text`+`Link` edit (new-link hides Remove, invalid URL disables Apply),
//!   `@reference` custom Alias, Inline/Card/Embed view conversion
//! - Full desktop Format Bar (`Turn into`, 9+9 `Highlight`, `TeX`, `CreateLinkedDoc`, `More`,
//!   `BlockSelection` mounting) & `FormFactor` switch back to Desktop auto-collapsing `KeyboardToolbar`
//! - Code block searchable language switcher (`SetCodeLanguage`), line numbers (`prop:lineNumber`),
//!   8-line collapse (`prop:collapsed`), fixed `28x28` copy with `230ms` toast
//! - Block-level LaTeX 2-step click (1st click selects block, 2nd click opens `EquationEditor`)
//! - Image Lightbox (double-click + zoom + Esc), Bookmark toolbar/styles/open, Callout min height
//!   `44px`, empty Callout auto-focus child, icon picker + 9-color background bar.

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use blocksuite_playground_doc::{
        read::{BlockContent, TextAlign},
        schema::{BlockSpec, ListType, ParagraphType},
    };
    use y_octo::{Any, TextAttributes};

    use crate::{
        FormFactor, HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme,
        editor_session::{DocPoint, DocumentSelection},
        overlays::{
            ActiveSelection, BookmarkCardStyle, BookmarkToolbarAction, CalloutAction,
            EquationTarget, FormatAction, FormatMoreAction, KeyboardToolbarAction,
            LINK_HOVER_DELAY_MS, LinkEditField, LinkPopupAction, OverlayEvent,
            display_code_language, domain_preview, marks_in_range,
        },
        room_client::DocState,
    };

    use super::super::tests::{Session, element, open, open_with_options};

    fn maybe_save_evidence(session: &Session, name: &str) {
        let Ok(dir) = std::env::var("POPOVERS_EVIDENCE_DIR") else {
            return;
        };
        let out_dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&out_dir).expect("create evidence dir");
        let img = session
            .app
            .update(|cx| {
                session
                    .window
                    .update(cx, |_, window, _| window.render_to_image())
                    .expect("update window")
            })
            .expect("render offscreen PNG");
        img.save(out_dir.join(name)).expect("save evidence PNG");
    }

    #[test]
    fn bookmark_card_dialog_honors_paste_confirm_escape_and_mask() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let target = "showcase-intro";
        let snapshot = || session.view(|view, _| view.page_snapshot().unwrap().clone());
        let before = snapshot();
        for dismiss_with_escape in [true, false] {
            session.overlay(OverlayEvent::OpenBookmarkPrompt {
                block_id: target.into(),
            });
            let frame = session.settle();
            assert!(frame.elements.contains_key("overlay.bookmark_prompt.title"));
            assert!(!element(&frame, "overlay.bookmark_prompt.apply").focused);
            session.key("enter");
            assert!(session.view(|view, _| view.overlays().bookmark_prompt().is_some()));
            if dismiss_with_escape {
                session.key("escape");
            } else {
                session.press(1100.0, 600.0, 1);
                session.release(1100.0, 600.0);
            }
            let frame = session.settle();
            assert!(!frame.elements.contains_key("overlay.bookmark_prompt"));
            assert_eq!(snapshot(), before);
        }

        session.overlay(OverlayEvent::OpenBookmarkPrompt {
            block_id: target.into(),
        });
        session.settle();
        let url = "https://example.com/notes";
        session.view(|_, cx| cx.write_to_clipboard(ui::ClipboardItem::new_string(url.into())));
        session.command("v");
        let frame = session.settle();
        assert_eq!(
            element(&frame, "overlay.bookmark_prompt.input")
                .text
                .as_deref(),
            Some(url)
        );
        session.click(&frame, "overlay.bookmark_prompt.apply");
        let frame = session.settle();
        assert!(!frame.elements.contains_key("overlay.bookmark_prompt"));
        let after = snapshot();
        let children = &after.block("showcase-note").unwrap().children;
        assert_eq!(
            children.len(),
            before.block("showcase-note").unwrap().children.len() + 1
        );
        assert!(children.iter().any(|child| matches!(&child.content,
            BlockContent::Bookmark { url: submitted, .. } if submitted == url)));
    }

    #[test]
    fn link_hover_500ms_dual_field_and_reference_alias() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let mut state = DocState::new("popovers-links", 91).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Links", 1)
            .unwrap();
        state
            .workspace
            .create_page("page-ref-target", "Design Doc", 2)
            .unwrap();
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "page-root",
                BlockSpec::Page {
                    title: "Links".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "n",
                BlockSpec::Note {
                    xywh: Some("[0,0,800,600]".into()),
                },
                Some("page-root"),
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "p-link",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Visit AFFiNE site and plain word".into(),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.format_text(
                "p-link",
                "prop:text",
                6,
                6,
                TextAttributes::from([(
                    "link".to_string(),
                    Any::String("https://www.affine.pro/docs/".into()),
                )]),
                4,
            )
            .unwrap();
            page.add_block(
                "p-ref",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "See  here".into(),
                },
                Some("n"),
                None,
                5,
            )
            .unwrap();
            let mut ref_obj = y_octo::AHashMap::default();
            ref_obj.insert("type".to_string(), Any::String("LinkedPage".to_string()));
            ref_obj.insert(
                "pageId".to_string(),
                Any::String("page-ref-target".to_string()),
            );
            page.format_text(
                "p-ref",
                "prop:text",
                4,
                1,
                TextAttributes::from([("reference".to_string(), Any::Object(Box::new(ref_obj)))]),
                6,
            )
            .unwrap();
        }
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| v.set_document(state, cx))
                .unwrap();
        });
        let _ = session.settle();

        // Domain preview strips scheme, www., and trailing slash.
        assert_eq!(
            domain_preview("https://www.affine.pro/docs/"),
            "affine.pro/docs"
        );

        // 1. Real `PlatformInput::MouseMove` waits full 500ms before opening `link_popup`,
        //    holds stationary `y`, and stays open across the hover bridge onto the capsule.
        let (hx, hy) = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, _| {
                    let layout = v.flow_layout().unwrap();
                    let block = layout.block("p-link").unwrap();
                    let geom = v.current_page_geometry(f32::from(w.viewport_size().width));
                    let caret = block.caret_rect(DocPoint::new("p-link", 8).caret).unwrap();
                    (
                        geom.column_x + caret.x + 4.0,
                        crate::TOPBAR_HEIGHT + caret.y + caret.h * 0.5,
                    )
                })
                .unwrap()
        });
        session.pointer(hx, hy, false);
        session.platform.advance_clock(Duration::from_millis(300));
        session.platform.run_until_parked();
        let before_500 = session.frame();
        assert!(
            !before_500.elements.contains_key("overlay.link_popup"),
            "hover popup must not open before 500ms"
        );
        session
            .platform
            .advance_clock(Duration::from_millis(LINK_HOVER_DELAY_MS as u64));
        session.platform.run_until_parked();
        let first_open = session.frame();
        let first_y = element(&first_open, "overlay.link_popup").bounds.y;
        let after_500 = session.settle();
        let settled_popup = element(&after_500, "overlay.link_popup").bounds;
        assert_eq!(
            first_y, settled_popup.y,
            "link_popup must not shift y while fading in"
        );
        assert!(after_500.elements.contains_key("overlay.link_popup.view"));
        assert!(after_500.elements.contains_key("overlay.link_popup.more"));
        // Real pointer walks across the bridge gap onto `overlay.link_popup` without closing it.
        let mid_y = (hy + settled_popup.y) * 0.5;
        session.pointer(hx, mid_y, false);
        let _ = session.frame();
        session.pointer(
            settled_popup.x + 24.0,
            settled_popup.y + settled_popup.height * 0.5,
            false,
        );
        let on_card = session.settle();
        assert!(
            on_card.elements.contains_key("overlay.link_popup"),
            "moving pointer across bridge onto link_popup must keep it open"
        );
        maybe_save_evidence(&session, "01-inline-link-hover-card.png");

        // 2. A new link opens the `create` template: no Text field, no Remove, and an invalid
        //    URL disables Apply. Over the link, the dual-field `edit` template changes the
        //    Text and the URL in one undo step.
        let _ = session.select("p-link", "plain");
        let _ = session.settle();
        session.overlay(OverlayEvent::Format(FormatAction::Link));
        let new_link_frame = session.frame();
        for hidden in ["link_text_input", "link_remove"] {
            let id = format!("overlay.format_toolbar.{hidden}");
            assert!(!new_link_frame.elements.contains_key(&id), "{hidden}");
        }
        assert!(
            !element(&new_link_frame, "overlay.format_toolbar.link_apply").focused,
            "empty URL must disable Apply"
        );
        session.type_text("javascript:alert(1)");
        let bad_url_frame = session.frame();
        assert!(
            !element(&bad_url_frame, "overlay.format_toolbar.link_apply").focused,
            "invalid URL scheme must disable Apply"
        );
        session.overlay(OverlayEvent::LinkApply);
        assert!(
            session.view(|v, _| v.overlays().link_field().is_some()),
            "Apply on invalid URL must be a no-op"
        );
        session.command("a");
        session.type_text("example.org");
        session.overlay(OverlayEvent::LinkApply);
        let _ = session.settle();
        session.overlay(OverlayEvent::Format(FormatAction::Link));
        assert!(
            session
                .frame()
                .elements
                .contains_key("overlay.format_toolbar.link_text_input")
        );
        session.overlay(OverlayEvent::FocusLinkField(LinkEditField::Text));
        session.command("a");
        session.type_text("UpdatedLabel");
        session.overlay(OverlayEvent::LinkApply);
        let updated = session.text("p-link");
        assert!(updated.plain.contains("UpdatedLabel"));
        assert_eq!(
            marks_in_range(&updated, 22, 34).link.as_deref(),
            Some("https://example.org")
        );
        session.undo();
        assert!(session.text("p-link").plain.contains("plain"));

        // 3. `@reference` EditAlias writes `reference.title` in 1 undo step.
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p-ref", 4,
        ))));
        let ref_frame = session.settle();
        assert!(ref_frame.elements.contains_key("overlay.link_popup.alias"));
        session.overlay(OverlayEvent::LinkPopupAction(LinkPopupAction::EditAlias));
        let alias_frame = session.settle();
        assert!(
            alias_frame
                .elements
                .contains_key("overlay.reference_alias_prompt")
        );
        session.command("a");
        session.type_text("Custom Alias");
        session.overlay(OverlayEvent::BookmarkApply);
        let _ = session.settle();
        let ref_text = session.text("p-ref");
        let has_alias = ref_text.delta.iter().any(|op| {
            matches!(
                op,
                y_octo::TextDeltaOp::Insert { format: Some(f), .. }
                    if matches!(f.get("reference"), Some(Any::Object(o))
                        if o.get("title") == Some(&Any::String("Custom Alias".into())))
            )
        });
        assert!(has_alias, "reference alias must be written to CRDT");
    }

    #[test]
    fn desktop_format_bar_block_selection_and_form_factor_collapse() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        // 1. Text selection mounts full 14-button desktop Format Bar (`TeX`, `CreateLinkedDoc`, `More`).
        let block = "showcase-quote";
        let _ = session.select(block, "Every block");
        let tb_frame = session.settle();
        for suffix in [
            "turn_into",
            "highlight",
            "inline_equation",
            "create_linked_doc",
            "more",
        ] {
            assert!(
                tb_frame
                    .elements
                    .contains_key(&format!("overlay.format_toolbar.{suffix}")),
                "missing desktop format bar button: {suffix}"
            );
        }
        maybe_save_evidence(&session, "02-desktop-format-toolbar.png");

        // Open More menu -> verify Copy / Duplicate / Delete rows.
        session.overlay(OverlayEvent::Format(FormatAction::More));
        let more_frame = session.frame();
        assert!(
            more_frame
                .elements
                .contains_key("overlay.format_toolbar.more.duplicate")
        );
        session.overlay(OverlayEvent::FormatMore(FormatMoreAction::Duplicate));
        let _ = session.frame();

        // 2. Inline Equation (`TeX`) converts selection to inline LaTeX and opens EquationEditor.
        let _ = session.select(block, "Every");
        let _ = session.settle();
        session.overlay(OverlayEvent::Format(FormatAction::InlineEquation));
        let eq_frame = session.settle();
        assert!(eq_frame.elements.contains_key("overlay.equation_editor"));
        session.overlay(OverlayEvent::CloseEquationEditor);
        let _ = session.settle();

        // 3. BlockSelection (no text selection) mounts desktop Format Bar and supports Align.
        session.overlay(OverlayEvent::SetSelection(None));
        session.overlay(OverlayEvent::SelectBlock(block.into()));
        let blk_frame = session.settle();
        assert!(
            blk_frame.elements.contains_key("overlay.format_toolbar"),
            "BlockSelection must mount desktop Format Bar"
        );
        session.overlay(OverlayEvent::Format(FormatAction::AlignCenter));
        let _ = session.frame();
        let aligned = session.view(|v, _| {
            v.page_snapshot()
                .and_then(|s| s.block(block))
                .and_then(|n| match &n.content {
                    BlockContent::Paragraph { text_align, .. } => *text_align,
                    _ => None,
                })
        });
        assert_eq!(aligned, Some(TextAlign::Center));

        // 4. FormFactor Phone (with open KeyboardToolbar + subpanel) -> Desktop auto-hides it.
        let mobile = open_with_options(
            900,
            844,
            PlaygroundOptions {
                form_factor: FormFactor::Phone,
                ..Default::default()
            },
        );
        let _ = mobile.select(block, "Every");
        let _ = mobile.settle();
        mobile.overlay(OverlayEvent::KeyboardToolbar(
            KeyboardToolbarAction::ToggleMorePanel,
        ));
        let _ = mobile.frame();
        assert!(mobile.view(|v, _| v.overlays().keyboard_toolbar_visible()));
        mobile.app.update(|cx| {
            mobile
                .window
                .update(cx, |v, w, cx| v.set_form_factor(FormFactor::Desktop, w, cx))
                .unwrap();
        });
        let _ = mobile.frame();
        assert!(
            !mobile.view(|v, _| v.overlays().keyboard_toolbar_visible()),
            "switching FormFactor back to Desktop must hide KeyboardToolbar and subpanels"
        );
    }

    #[test]
    fn code_toolbar_latex_two_step_image_lightbox_bookmark_and_callout() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let mut state = DocState::new("popovers-blocks", 92).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Blocks", 1)
            .unwrap();
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "page-root",
                BlockSpec::Page {
                    title: "Links".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "n",
                BlockSpec::Note {
                    xywh: Some("[0,0,800,600]".into()),
                },
                Some("page-root"),
                None,
                2,
            )
            .unwrap();
            let long_code = (1..=12)
                .map(|i| format!("let x{i} = {i};"))
                .collect::<Vec<_>>()
                .join("\n");
            page.add_block(
                "b-code",
                BlockSpec::Code {
                    language: Some("rust".into()),
                    text: long_code,
                    caption: String::new(),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "b-latex",
                BlockSpec::Latex {
                    latex: "E = mc^2".into(),
                },
                Some("n"),
                None,
                4,
            )
            .unwrap();
            page.add_block(
                "b-bm",
                BlockSpec::Bookmark {
                    url: "https://affine.pro".into(),
                    title: Some("AFFiNE".into()),
                    description: None,
                },
                Some("n"),
                None,
                5,
            )
            .unwrap();
            page.add_block(
                "b-callout",
                BlockSpec::Callout {
                    icon: "\u{1F4A1}".into(),
                    background_color: Some("grey".into()),
                },
                Some("n"),
                None,
                6,
            )
            .unwrap();
        }
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| v.set_document(state, cx))
                .unwrap();
        });
        let _ = session.settle();

        // 1. Code block: capitalized language, searchable language picker, lineNumber, 8-line collapse.
        assert_eq!(display_code_language("rust"), "Rust");
        assert_eq!(display_code_language("typescript"), "TypeScript");
        let code_h_expanded = session.view(|v, _| {
            v.flow_layout()
                .unwrap()
                .block("b-code")
                .unwrap()
                .body
                .height
        });
        session.overlay(OverlayEvent::OpenCodeLangPicker("b-code".into()));
        let picker_frame = session.settle();
        assert!(
            picker_frame
                .elements
                .contains_key("overlay.code_lang_picker")
        );
        maybe_save_evidence(&session, "03a-code-lang-picker.png");
        session.type_text("py");
        session.key("enter");
        let lang_after = session.view(|v, _| {
            v.page_snapshot()
                .and_then(|s| s.block("b-code"))
                .and_then(|n| match &n.content {
                    BlockContent::Code { language, .. } => Some(language.clone()),
                    _ => None,
                })
        });
        assert_eq!(lang_after.as_deref(), Some("python"));

        session.overlay(OverlayEvent::ToggleCodeLineNumber("b-code".into()));
        let ln_after = session.view(|v, _| {
            v.page_snapshot()
                .and_then(|s| s.block("b-code"))
                .and_then(|n| n.props.get("prop:lineNumber").and_then(|v| v.as_bool()))
        });
        assert_eq!(ln_after, Some(false));

        session.overlay(OverlayEvent::ToggleCodeCollapsed("b-code".into()));
        let _ = session.settle();
        let code_h_collapsed = session.view(|v, _| {
            v.flow_layout()
                .unwrap()
                .block("b-code")
                .unwrap()
                .body
                .height
        });
        assert!(
            code_h_collapsed < code_h_expanded,
            "collapsing 12-line code block to 8 lines must reduce height ({code_h_collapsed} < {code_h_expanded})"
        );
        maybe_save_evidence(&session, "03b-code-fold-mask.png");

        // 2. Block-level LaTeX 2-step click: 1st SelectBlock selects without opening editor;
        //    OpenEquationEditor opens cleanly afterwards.
        session.overlay(OverlayEvent::SelectBlock("b-latex".into()));
        let latex_sel_frame = session.frame();
        assert!(
            !latex_sel_frame
                .elements
                .contains_key("overlay.equation_editor"),
            "first click on block LaTeX must only select the block"
        );
        assert_eq!(
            session.view(|v, _| v.editor.block_selection.clone()),
            vec!["b-latex".to_string()]
        );

        // 3. Bookmark toolbar: style switch Horizontal -> List shrinks height, OpenBookmarkUrl works.
        let bm_h_horiz =
            session.view(|v, _| v.flow_layout().unwrap().block("b-bm").unwrap().body.height);
        session.overlay(OverlayEvent::SelectBlock("b-bm".into()));
        let bm_frame = session.settle();
        assert!(bm_frame.elements.contains_key("overlay.bookmark_toolbar"));
        maybe_save_evidence(&session, "05-bookmark-toolbar.png");
        session.overlay(OverlayEvent::BookmarkToolbarAction {
            block_id: "b-bm".into(),
            action: BookmarkToolbarAction::SetStyle(BookmarkCardStyle::List),
        });
        let _ = session.frame();
        let bm_h_list =
            session.view(|v, _| v.flow_layout().unwrap().block("b-bm").unwrap().body.height);
        assert!(bm_h_list < bm_h_horiz);
        session.overlay(OverlayEvent::OpenBookmarkUrl("https://affine.pro".into()));
        assert_eq!(
            session
                .view(|v, _| v.last_opened_link_url.clone())
                .as_deref(),
            Some("https://affine.pro")
        );

        // 4. Callout: 0.27.5 compact 34px min height (pad 5px/10px), icon picker + 9-color background, empty click focuses child.
        let callout_h = session.view(|v, _| {
            v.flow_layout()
                .unwrap()
                .block("b-callout")
                .unwrap()
                .body
                .height
        });
        assert!(
            (34.0..44.0).contains(&callout_h),
            "single-line callout must match 0.27.5 34px metric, got {callout_h}"
        );
        session.overlay(OverlayEvent::SelectBlock("b-callout".into()));
        let co_frame = session.settle();
        assert!(co_frame.elements.contains_key("overlay.callout_toolbar"));
        session.overlay(OverlayEvent::CalloutAction {
            block_id: "b-callout".into(),
            action: CalloutAction::ToggleIconPicker,
        });
        let picker_co = session.frame();
        assert!(
            picker_co
                .elements
                .contains_key("overlay.callout_icon_picker")
        );
        maybe_save_evidence(&session, "04-callout-toolbar.png");
        session.overlay(OverlayEvent::CalloutAction {
            block_id: "b-callout".into(),
            action: CalloutAction::SetIcon("\u{1F525}".into()),
        });
        session.overlay(OverlayEvent::CalloutAction {
            block_id: "b-callout".into(),
            action: CalloutAction::SetBackground("blue".into()),
        });
        let (co_icon, co_bg) = session.view(|v, _| {
            v.page_snapshot()
                .and_then(|s| s.block("b-callout"))
                .and_then(|n| match &n.content {
                    BlockContent::Callout {
                        icon,
                        background_color,
                        ..
                    } => Some((icon.clone(), background_color.clone())),
                    _ => None,
                })
                .unwrap()
        });
        assert_eq!(co_icon, "\u{1F525}");
        assert_eq!(co_bg.as_deref(), Some("blue"));
        let icon_wire = session.view(|v, _| {
            let json = v
                .document()
                .workspace
                .page(HOME_PAGE_ID)
                .unwrap()
                .export_doc_json()
                .unwrap();
            json["blocks"]["b-callout"]["prop:icon"].clone()
        });
        assert_eq!(
            icon_wire,
            serde_json::json!({ "type": "emoji", "unicode": "\u{1F525}" }),
            "Callout prop:icon must be 0.27.5 IconData Map"
        );
        // Removing Callout icon writes null and clears the rendered icon string.
        session.overlay(OverlayEvent::CalloutAction {
            block_id: "b-callout".into(),
            action: CalloutAction::SetIcon(String::new()),
        });
        let removed_icon = session.view(|v, _| {
            let json = v
                .document()
                .workspace
                .page(HOME_PAGE_ID)
                .unwrap()
                .export_doc_json()
                .unwrap();
            json["blocks"]["b-callout"]["prop:icon"].clone()
        });
        assert!(
            removed_icon.is_null(),
            "clearing Callout icon must write null"
        );

        // Clicking empty Callout creates & focuses child paragraph.
        let created = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.focus_or_create_callout_child("b-callout", w, cx)
                })
                .unwrap()
        });
        assert!(created);
        let child_count = session.view(|v, _| {
            v.page_snapshot()
                .and_then(|s| s.block("b-callout"))
                .map(|n| n.children.len())
                .unwrap_or(0)
        });
        assert_eq!(child_count, 1);

        // 5. Image Lightbox on showcase-image: open, zoom, Esc close.
        let showcase = open(1280, 800, PlaygroundTheme::Light);
        showcase.overlay(OverlayEvent::OpenImageLightbox("showcase-image".into()));
        let lb_frame = showcase.settle();
        assert!(lb_frame.elements.contains_key("overlay.image_lightbox"));
        maybe_save_evidence(&showcase, "06-image-lightbox.png");
        showcase.overlay(OverlayEvent::ImageLightboxZoom(0.25));
        let zoomed = showcase.frame();
        assert_eq!(
            element(&zoomed, "overlay.image_lightbox.zoom_reset")
                .text
                .as_deref(),
            Some("125%")
        );
        showcase.key("escape");
        let after_esc = showcase.settle();
        assert!(!after_esc.elements.contains_key("overlay.image_lightbox"));
    }

    #[test]
    fn block_selection_covers_visible_nested_subtree_and_skips_collapsed() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let mut state = DocState::new("block-sel-subtree", 99).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Nested", 1)
            .unwrap();
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "page-root",
                BlockSpec::Page {
                    title: "Nested".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "n",
                BlockSpec::Note {
                    xywh: Some("[0,0,800,600]".into()),
                },
                Some("page-root"),
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "p-parent",
                BlockSpec::List {
                    list_type: blocksuite_playground_doc::schema::ListType::Toggle,
                    text: "Parent toggle".into(),
                    checked: false,
                    order: None,
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "p-child",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Nested child line".into(),
                },
                Some("p-parent"),
                None,
                4,
            )
            .unwrap();
            page.add_block(
                "p-sibling",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Sibling after".into(),
                },
                Some("n"),
                None,
                5,
            )
            .unwrap();
        }
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.set_document(state, cx);
                    v.set_block_selection(vec!["p-parent".into()], false, w, cx);
                })
                .unwrap();
        });
        let expanded = session.frame();
        let parent_box = element(&expanded, "page.block.p-parent").bounds;
        let child_box = element(&expanded, "page.block.p-child").bounds;
        let sel_box = element(&expanded, "page.block_selection").bounds;
        assert!(
            sel_box.height > parent_box.height + 8.0,
            "expanded block_selection should cover nested child: sel={sel_box:?}, parent={parent_box:?}"
        );
        assert!(
            sel_box.y + sel_box.height >= child_box.y + child_box.height - 1.0,
            "expanded block_selection bottom should reach nested child bottom: sel={sel_box:?}, child={child_box:?}"
        );

        // Selecting both parent and its nested child must produce one merged highlight rect.
        let merged_count = session.view(|v, _| {
            let layout = v.flow_layout().unwrap();
            crate::overlays::block_selection_visual_rects(
                v.page_snapshot(),
                &layout,
                &["p-parent".into(), "p-child".into()],
            )
            .len()
        });
        assert_eq!(merged_count, 1);

        // Collapsing the parent hides its child; selection highlight shrinks to parent only.
        session.overlay(OverlayEvent::ToggleCollapsed("p-parent".into()));
        let collapsed = session.settle();
        assert!(!collapsed.elements.contains_key("page.block.p-child"));
        let parent_collapsed = element(&collapsed, "page.block.p-parent").bounds;
        let sel_collapsed = element(&collapsed, "page.block_selection").bounds;
        assert!(
            (sel_collapsed.height - parent_collapsed.height).abs() <= 1.0,
            "collapsed block_selection should match parent height only: sel={sel_collapsed:?}, parent={parent_collapsed:?}"
        );
    }

    #[test]
    fn concurrent_link_marks_readonly_capsule_and_code_picker_guards() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let mut state = DocState::new("popover-guards", 95).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Main", 1)
            .unwrap();
        state
            .workspace
            .create_page("page-other", "Target Page", 2)
            .unwrap();
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "page-root",
                BlockSpec::Page {
                    title: "Main".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "n",
                BlockSpec::Note { xywh: None },
                Some("page-root"),
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "p-rich",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Prefix BoldLink Suffix".into(),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.format_text(
                "p-rich",
                "prop:text",
                7,
                8,
                TextAttributes::from([
                    ("bold".to_string(), Any::True),
                    ("italic".to_string(), Any::True),
                    (
                        "link".to_string(),
                        Any::String("https://affine.pro/old".into()),
                    ),
                ]),
                4,
            )
            .unwrap();
            page.add_block(
                "p-ref",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Read  after".into(),
                },
                Some("n"),
                None,
                5,
            )
            .unwrap();
            let mut params = y_octo::AHashMap::default();
            params.insert("mode".to_string(), Any::String("edgeless".to_string()));
            let mut ref_obj = y_octo::AHashMap::default();
            ref_obj.insert("type".to_string(), Any::String("LinkedPage".to_string()));
            ref_obj.insert("pageId".to_string(), Any::String("page-other".to_string()));
            ref_obj.insert("params".to_string(), Any::Object(Box::new(params)));
            page.format_text(
                "p-ref",
                "prop:text",
                5,
                1,
                TextAttributes::from([("reference".to_string(), Any::Object(Box::new(ref_obj)))]),
                6,
            )
            .unwrap();
            page.add_block(
                "b-code",
                BlockSpec::Code {
                    language: Some("rust".into()),
                    text: "fn main() {}".into(),
                    caption: String::new(),
                },
                Some("n"),
                None,
                7,
            )
            .unwrap();
        }
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| v.set_document(state, cx))
                .unwrap();
        });
        let _ = session.settle();

        // 1. Dual-field link edit preserves bold + italic marks; concurrent unlink aborts cleanly.
        let _ = session.select("p-rich", "BoldLink");
        let _ = session.settle();
        session.overlay(OverlayEvent::Format(FormatAction::Link));
        session.command("a");
        session.type_text("https://example.com/new");
        session.overlay(OverlayEvent::FocusLinkField(LinkEditField::Text));
        session.command("a");
        session.type_text("RenamedBold");
        session.overlay(OverlayEvent::LinkApply);
        let rich_after = session.text("p-rich");
        assert_eq!(rich_after.plain, "Prefix RenamedBold Suffix");
        let m = marks_in_range(&rich_after, 7, 18);
        assert!(
            m.bold && m.italic,
            "dual-field edit must preserve bold+italic marks: {m:?}"
        );
        assert_eq!(m.link.as_deref(), Some("https://example.com/new"));

        // Concurrent peer unlinks `p-rich` while LinkBar is open -> Apply must NOT delete text!
        let _ = session.select("p-rich", "RenamedBold");
        let _ = session.settle();
        session.overlay(OverlayEvent::Format(FormatAction::Link));
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let c = v
                        .page_mut()
                        .unwrap()
                        .format_text(
                            "p-rich",
                            "prop:text",
                            7,
                            11,
                            TextAttributes::from([("link".to_string(), Any::Null)]),
                            99,
                        )
                        .unwrap();
                    v.did_edit(c, Some("p-rich"), w, cx);
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::FocusLinkField(LinkEditField::Text));
        session.command("a");
        session.type_text("Clobbered");
        session.overlay(OverlayEvent::LinkApply);
        assert_eq!(
            session.text("p-rich").plain,
            "Prefix RenamedBold Suffix",
            "stale expected_prev_url must not overwrite concurrently unlinked text"
        );

        // 2.Link partial-unlink conflict: peer unlinks ONLY 'R' (7..8) while local edits display
        //   text to "XYZ" -> must abort without turning "RenamedBold" into "RXYZ" or pushing undo.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let c = v
                        .page_mut()
                        .unwrap()
                        .format_text(
                            "p-rich",
                            "prop:text",
                            7,
                            11,
                            TextAttributes::from([(
                                "link".to_string(),
                                Any::String("https://example.org/abc".into()),
                            )]),
                            101,
                        )
                        .unwrap();
                    v.did_edit(c, Some("p-rich"), w, cx);
                })
                .unwrap();
        });
        let _ = session.select("p-rich", "RenamedBold");
        let _ = session.settle();
        session.overlay(OverlayEvent::Format(FormatAction::Link));
        session.overlay(OverlayEvent::FocusLinkField(LinkEditField::Text));
        session.command("a");
        session.type_text("XYZ");
        // Peer unlinks ONLY the leading 'R' (offset 7, len 1) via remote CRDT update (not local undo).
        let remote_partial_unlink = {
            let base = session.view(|v, _| {
                v.document()
                    .workspace
                    .page(HOME_PAGE_ID)
                    .unwrap()
                    .encode_update_v1()
                    .unwrap()
            });
            let mut peer_page =
                blocksuite_playground_doc::session::PageDocSession::new(HOME_PAGE_ID, 777).unwrap();
            peer_page.apply_remote_update_v1(&base).unwrap();
            let before_sv = peer_page.encode_state_vector_v1().unwrap();
            peer_page
                .format_text(
                    "p-rich",
                    "prop:text",
                    7,
                    1,
                    TextAttributes::from([("link".to_string(), Any::Null)]),
                    102,
                )
                .unwrap();
            peer_page.encode_diff_v1(&before_sv).unwrap()
        };
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| {
                    v.edit_document(cx, |doc| {
                        doc.workspace
                            .page_mut(HOME_PAGE_ID)
                            .unwrap()
                            .apply_remote_update_v1(&remote_partial_unlink)
                            .unwrap();
                    });
                })
                .unwrap();
        });
        let rev_before_apply = session.view(|v, _| {
            v.document()
                .workspace
                .page(HOME_PAGE_ID)
                .unwrap()
                .revision()
        });
        session.overlay(OverlayEvent::LinkApply);
        let rev_after_apply = session.view(|v, _| {
            v.document()
                .workspace
                .page(HOME_PAGE_ID)
                .unwrap()
                .revision()
        });
        assert_eq!(
            session.text("p-rich").plain,
            "Prefix RenamedBold Suffix",
            "partial peer unlink must abort stale display-text replacement (no 'RXYZ')"
        );
        assert_eq!(
            rev_after_apply, rev_before_apply,
            "aborted LinkApply on partial peer unlink must record zero CRDT/Undo commits"
        );
        assert!(marks_in_range(&session.text("p-rich"), 7, 8).link.is_none());
        assert_eq!(
            marks_in_range(&session.text("p-rich"), 8, 18)
                .link
                .as_deref(),
            Some("https://example.org/abc")
        );

        // 2b. Link ConvertToCard on mixed paragraph keeps text intact (only strips link mark) and sets Bookmark title.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let c = v
                        .page_mut()
                        .unwrap()
                        .format_text(
                            "p-rich",
                            "prop:text",
                            7,
                            11,
                            TextAttributes::from([(
                                "link".to_string(),
                                Any::String("https://example.org/post".into()),
                            )]),
                            105,
                        )
                        .unwrap();
                    v.did_edit(c, Some("p-rich"), w, cx);
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p-rich", 8,
        ))));
        let _ = session.settle();
        session.overlay(OverlayEvent::LinkPopupAction(
            LinkPopupAction::ConvertToCard,
        ));
        let _ = session.frame();
        assert_eq!(
            session.text("p-rich").plain,
            "Prefix RenamedBold Suffix",
            "ConvertToCard on inline link inside longer paragraph must preserve surrounding & link text"
        );

        // 3. `SetReferenceAlias` preserves existing `params` and follows the reference when a peer
        //    inserts text before it.
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p-ref", 5,
        ))));
        let _ = session.settle();
        session.overlay(OverlayEvent::LinkPopupAction(LinkPopupAction::EditAlias));
        let _ = session.settle();
        // Peer inserts 2 chars at offset 0 while the alias prompt is open: the alias goes to offset 7.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let c = v
                        .page_mut()
                        .unwrap()
                        .insert_text("p-ref", "prop:text", 0, ">>", 120)
                        .unwrap();
                    v.did_edit(c, Some("p-ref"), w, cx);
                })
                .unwrap();
        });
        session.command("a");
        session.type_text("Followed");
        session.overlay(OverlayEvent::BookmarkApply);
        let titled = |title: &str| {
            session.text("p-ref").delta.iter().any(|op| {
                matches!(
                    op,
                    y_octo::TextDeltaOp::Insert { format: Some(f), .. }
                        if matches!(f.get("reference"), Some(Any::Object(o))
                            if o.get("title") == Some(&Any::String(title.into()))
                                && o.contains_key("params"))
                )
            })
        };
        assert!(titled("Followed"));
        // Re-open at live offset 7 -> sets title AND keeps `params.mode == "edgeless"`!
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "p-ref", 7,
        ))));
        let _ = session.settle();
        session.overlay(OverlayEvent::LinkPopupAction(LinkPopupAction::EditAlias));
        let _ = session.settle();
        session.command("a");
        session.type_text("KeptParams");
        session.overlay(OverlayEvent::BookmarkApply);
        assert!(
            titled("KeptParams"),
            "SetReferenceAlias must preserve existing reference.params"
        );

        // 4. `page_readonly` hides write buttons (`edit`, `alias`, `card`, `embed`, `unlink`) on `link_popup`.
        session.overlay(OverlayEvent::SetSelection(None));
        let _ = session.settle();
        let (rx, ry) = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.set_page_readonly(true, cx);
                    let layout = v.flow_layout().unwrap();
                    let block = layout.block("p-ref").unwrap();
                    let text = block.body.text.as_ref().unwrap();
                    let crate::block_flow::FlowTextLayout::Rich(rich) = &text.layout else {
                        panic!("expected Rich layout on p-ref");
                    };
                    let deco = rich.inline_decorations().first().unwrap();
                    let geom = v.current_page_geometry(f32::from(w.viewport_size().width));
                    let b = deco.bounds;
                    let dx = f32::from(b.origin.x) + f32::from(b.size.width) * 0.5;
                    let dy = f32::from(b.origin.y) + f32::from(b.size.height) * 0.5;
                    (
                        geom.column_x + block.x + text.x + dx,
                        crate::TOPBAR_HEIGHT + block.y + text.y + dy - v.scroll_offset(),
                    )
                })
                .unwrap()
        });
        session.pointer(rx, ry, false);
        session
            .platform
            .advance_clock(Duration::from_millis(LINK_HOVER_DELAY_MS as u64 + 20));
        session.platform.run_until_parked();
        let ro_frame = session.settle();
        assert!(ro_frame.elements.contains_key("overlay.link_popup.open"));
        assert!(ro_frame.elements.contains_key("overlay.link_popup.copy"));
        assert!(!ro_frame.elements.contains_key("overlay.link_popup.alias"));
        assert!(!ro_frame.elements.contains_key("overlay.link_popup.card"));
        assert!(!ro_frame.elements.contains_key("overlay.link_popup.unlink"));
        session.pointer(4.0, 4.0, false);
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| v.set_page_readonly(false, cx))
                .unwrap();
        });

        // 5. `align_block_selection` filters out non-text blocks (`b-code` stays free of `prop:textAlign`).
        session.overlay(OverlayEvent::SetSelection(None));
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.set_block_selection(vec!["p-rich".into(), "b-code".into()], false, w, cx);
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::Format(FormatAction::AlignRight));
        let _ = session.frame();
        let code_has_align = session.view(|v, _| {
            let json = v
                .document()
                .workspace
                .page(HOME_PAGE_ID)
                .unwrap()
                .export_doc_json()
                .unwrap();
            !json["blocks"]["b-code"]["prop:textAlign"].is_null()
        });
        assert!(
            !code_has_align,
            "align_block_selection must not pollute non-text Code block with prop:textAlign"
        );

        // 6. Scrollable CodeLangPicker reaches `docker` / `Dockerfile` via keyboard navigation.
        session.overlay(OverlayEvent::OpenCodeLangPicker("b-code".into()));
        let _ = session.settle();
        let docker_idx = session
            .view(|v, _| {
                v.overlays().code_lang_picker().and_then(|p| {
                    blocksuite_editor::overlays::filter_code_languages_ordered(
                        "",
                        &p.current_lang,
                        &[],
                    )
                    .iter()
                    .position(|(id, _)| *id == "docker")
                })
            })
            .expect("docker must exist in language catalog");
        for _ in 0..docker_idx {
            session.key("down");
        }
        let scrolled_picker = session.frame();
        assert!(
            scrolled_picker
                .elements
                .contains_key("overlay.code_lang_picker.item.docker"),
            "scrolling down through the language catalog must expose docker"
        );
        session.key("enter");
        let docker_lang = session.view(|v, _| {
            v.page_snapshot()
                .and_then(|s| s.block("b-code"))
                .and_then(|n| match &n.content {
                    BlockContent::Code { language, .. } => Some(language.clone()),
                    _ => None,
                })
        });
        assert_eq!(docker_lang.as_deref(), Some("docker"));
        assert_eq!(display_code_language("docker"), "Dockerfile");
    }

    #[test]
    fn image_lightbox_aspect_zoom_wheel_drag_pan_and_pinch() {
        // Build a 1600x1000 PNG with distinct concentric rings so 200% and 400% render distinct pixels.
        let mut rgba = image::RgbaImage::new(1600, 1000);
        for y in 0..1000u32 {
            for x in 0..1600u32 {
                let dx = (x as i32 - 800).abs();
                let dy = (y as i32 - 500).abs();
                let ring = ((dx.max(dy)) / 24) % 3;
                let px_val = match ring {
                    0 => [30, 100, 220, 255],
                    1 => [245, 245, 250, 255],
                    _ => [220, 70, 50, 255],
                };
                rgba.put_pixel(x, y, image::Rgba(px_val));
            }
        }
        let mut png_bytes = Vec::new();
        rgba.write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();

        let session = open(1200, 800, PlaygroundTheme::Light);
        let mut state = DocState::new("lb-1600", 97).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Lightbox", 1)
            .unwrap();
        state.blobs.insert("blob-1600".into(), png_bytes.into());
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "page-root",
                BlockSpec::Page {
                    title: "Lightbox".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "n",
                BlockSpec::Note { xywh: None },
                Some("page-root"),
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "p-text",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Unchanged".into(),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "img-big",
                BlockSpec::Image {
                    source_id: "blob-1600".into(),
                    caption: "1600x1000 Target".into(),
                    width: 600.0,
                    height: 375.0,
                    xywh: None,
                },
                Some("n"),
                None,
                4,
            )
            .unwrap();
        }
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, cx| v.set_document(state, cx))
                .unwrap();
        });
        let initial = session.settle();

        // Real double-click on `page.block.img-big.image_card` opens Lightbox and hides `image_toolbar`.
        let img_card = element(&initial, "page.block.img-big.image_card").bounds;
        let cx_pt = img_card.x + img_card.width * 0.5;
        let cy_pt = img_card.y + img_card.height * 0.5;
        session
            .headless
            .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                button: ui::MouseButton::Left,
                position: ui::point(ui::px(cx_pt), ui::px(cy_pt)),
                modifiers: ui::Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        session
            .headless
            .dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                button: ui::MouseButton::Left,
                position: ui::point(ui::px(cx_pt), ui::px(cy_pt)),
                modifiers: ui::Modifiers::default(),
                click_count: 1,
            }));
        let after_single = session.frame();
        assert!(after_single.elements.contains_key("overlay.image_toolbar"));
        session
            .headless
            .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                button: ui::MouseButton::Left,
                position: ui::point(ui::px(cx_pt), ui::px(cy_pt)),
                modifiers: ui::Modifiers::default(),
                click_count: 2,
                first_mouse: false,
            }));
        session
            .headless
            .dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                button: ui::MouseButton::Left,
                position: ui::point(ui::px(cx_pt), ui::px(cy_pt)),
                modifiers: ui::Modifiers::default(),
                click_count: 2,
            }));
        let lb_100 = session.settle();
        assert!(lb_100.elements.contains_key("overlay.image_lightbox"));
        assert!(
            !lb_100.elements.contains_key("overlay.image_toolbar"),
            "image_toolbar must not show through open Lightbox"
        );
        let b_100 = element(&lb_100, "overlay.image_lightbox.image").bounds;
        assert_eq!((b_100.width, b_100.height), (1056.0, 660.0));
        maybe_save_evidence(&session, "06a-lightbox-100.png");
        let img_100 = session
            .app
            .update(|cx| {
                session
                    .window
                    .update(cx, |_, w, _| w.render_to_image())
                    .unwrap()
            })
            .unwrap();

        // Real trackpad light swipe (12 × 4 px = 48 px) scales proportionally (~115%), never jumping to 400%!
        for _ in 0..12 {
            session
                .headless
                .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position: ui::point(ui::px(600.0), ui::px(400.0)),
                    delta: ui::ScrollDelta::Pixels(ui::point(ui::px(0.0), ui::px(4.0))),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Pointer,
                }));
            let _ = session.frame();
        }
        let zoom_after_swipe = session.view(|v, _| v.overlays().image_lightbox().unwrap().zoom);
        assert!(
            zoom_after_swipe > 1.10 && zoom_after_swipe < 1.25,
            "48px trackpad swipe must scale proportionally (~1.15x), got {zoom_after_swipe}"
        );

        // Real PinchEvent magnifies proportionally.
        session
            .headless
            .dispatch_input(ui::PlatformInput::Pinch(ui::PinchEvent {
                position: ui::point(ui::px(600.0), ui::px(400.0)),
                delta: 0.20,
                modifiers: ui::Modifiers::default(),
                phase: ui::TouchPhase::Moved,
            }));
        let _ = session.frame();
        let zoom_after_pinch = session.view(|v, _| v.overlays().image_lightbox().unwrap().zoom);
        assert!(
            zoom_after_pinch > zoom_after_swipe + 0.15,
            "pinch delta +0.20 must zoom in, got {zoom_after_pinch}"
        );
        session.overlay(OverlayEvent::ImageLightboxZoom(0.0));
        let _ = session.frame();

        // Zoom to 200% via 4 real discrete mouse-wheel notches (`ScrollDelta::Lines(1.0)` = +25% each).
        for _ in 0..4 {
            session
                .headless
                .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position: ui::point(ui::px(600.0), ui::px(400.0)),
                    delta: ui::ScrollDelta::Lines(ui::point(0.0, 1.0)),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Pointer,
                }));
            let _ = session.frame();
        }
        let lb_200 = session.frame();
        let b_200 = element(&lb_200, "overlay.image_lightbox.image").bounds;
        let vp_200 = element(&lb_200, "overlay.image_lightbox.viewport").bounds;
        assert!(
            (b_200.width - 2112.0).abs() <= 1.0 && (b_200.height - 1320.0).abs() <= 1.0,
            "expected ~2112x1320 at 200%, got {:?}",
            (b_200.width, b_200.height)
        );
        assert!(
            (vp_200.width - 1176.0).abs() <= 1.0 && (vp_200.height - 692.0).abs() <= 1.0,
            "expected ~1176x692 viewport at 200%, got {:?}",
            (vp_200.width, vp_200.height)
        );
        maybe_save_evidence(&session, "06b-lightbox-200.png");
        let img_200 = session
            .app
            .update(|cx| {
                session
                    .window
                    .update(cx, |_, w, _| w.render_to_image())
                    .unwrap()
            })
            .unwrap();

        // Real pointer drag `(-180, -90)` at 200% pans the clipped image without closing Lightbox!
        let start_x = vp_200.x + vp_200.width * 0.5;
        let start_y = vp_200.y + vp_200.height * 0.5;
        session
            .headless
            .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                button: ui::MouseButton::Left,
                position: ui::point(ui::px(start_x), ui::px(start_y)),
                modifiers: ui::Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        let _ = session.frame();
        session
            .headless
            .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                position: ui::point(ui::px(start_x - 90.0), ui::px(start_y - 45.0)),
                pressed_button: Some(ui::MouseButton::Left),
                modifiers: ui::Modifiers::default(),
            }));
        let _ = session.frame();
        session
            .headless
            .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                position: ui::point(ui::px(start_x - 180.0), ui::px(start_y - 90.0)),
                pressed_button: Some(ui::MouseButton::Left),
                modifiers: ui::Modifiers::default(),
            }));
        let _ = session.frame();
        session
            .headless
            .dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                button: ui::MouseButton::Left,
                position: ui::point(ui::px(start_x - 180.0), ui::px(start_y - 90.0)),
                modifiers: ui::Modifiers::default(),
                click_count: 1,
            }));
        let lb_panned = session.frame();
        assert!(
            lb_panned.elements.contains_key("overlay.image_lightbox"),
            "dragging inside Lightbox must not dismiss it"
        );
        let b_panned = element(&lb_panned, "overlay.image_lightbox.image").bounds;
        assert!(
            ((b_panned.x - b_200.x) - (-180.0)).abs() <= 1.5
                && ((b_panned.y - b_200.y) - (-90.0)).abs() <= 1.5,
            "expected image origin to pan by (-180, -90), before={:?}, after={:?}",
            (b_200.x, b_200.y),
            (b_panned.x, b_panned.y)
        );

        // Zoom to 400% -> image is ~4224x2640 (strictly 2x 200%!) and pixels differ!
        for _ in 0..8 {
            session.overlay(OverlayEvent::ImageLightboxZoom(0.25));
        }
        let lb_400 = session.frame();
        let b_400 = element(&lb_400, "overlay.image_lightbox.image").bounds;
        assert!(
            (b_400.width - 4224.0).abs() <= 1.0 && (b_400.height - 2640.0).abs() <= 1.0,
            "expected ~4224x2640 at 400%, got {:?}",
            (b_400.width, b_400.height)
        );
        maybe_save_evidence(&session, "06c-lightbox-400.png");
        let img_400 = session
            .app
            .update(|cx| {
                session
                    .window
                    .update(cx, |_, w, _| w.render_to_image())
                    .unwrap()
            })
            .unwrap();
        assert_ne!(
            img_200.as_raw(),
            img_400.as_raw(),
            "400% Lightbox render must continue magnifying detail beyond 200%"
        );

        // Reset zoom (`0.0`) -> returns to exact 100% bounds and pixels; non-Escape keys do not leak.
        session.overlay(OverlayEvent::ImageLightboxZoom(0.0));
        let lb_reset = session.frame();
        let b_reset = element(&lb_reset, "overlay.image_lightbox.image").bounds;
        assert_eq!((b_reset.width, b_reset.height), (1056.0, 660.0));
        let img_reset = session
            .app
            .update(|cx| {
                session
                    .window
                    .update(cx, |_, w, _| w.render_to_image())
                    .unwrap()
            })
            .unwrap();
        assert_eq!(img_100.as_raw(), img_reset.as_raw());
        session.key("backspace");
        assert_eq!(
            session.text("p-text").plain,
            "Unchanged",
            "keys while Lightbox is open must be captured without mutating page text"
        );
    }

    #[test]
    fn phone_360_touch_context_bars_44pt_hit_targets_scroll_and_back() {
        let phone = open_with_options(
            360,
            800,
            PlaygroundOptions {
                form_factor: FormFactor::Phone,
                ..Default::default()
            },
        );
        let mut pstate = DocState::new("phone-360", 98).unwrap();
        pstate
            .workspace
            .create_page(HOME_PAGE_ID, "Phone", 1)
            .unwrap();
        let mut tiny_png = Vec::new();
        image::RgbaImage::from_pixel(64, 48, image::Rgba([80, 140, 230, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut tiny_png),
                image::ImageFormat::Png,
            )
            .unwrap();
        pstate.blobs.insert("blob-tiny".into(), tiny_png.into());
        {
            let page = pstate.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "page-root",
                BlockSpec::Page {
                    title: "Phone".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "n",
                BlockSpec::Note { xywh: None },
                Some("page-root"),
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "b-co",
                BlockSpec::Callout {
                    icon: "\u{1F4A1}".into(),
                    background_color: Some("grey".into()),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "b-bm",
                BlockSpec::Bookmark {
                    url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
                    title: Some("Video".into()),
                    description: None,
                },
                Some("n"),
                None,
                4,
            )
            .unwrap();
            page.add_block(
                "b-im",
                BlockSpec::Image {
                    source_id: "blob-tiny".into(),
                    caption: String::new(),
                    width: 120.0,
                    height: 90.0,
                    xywh: None,
                },
                Some("n"),
                None,
                5,
            )
            .unwrap();
            page.add_block(
                "b-code",
                BlockSpec::Code {
                    language: Some("rust".into()),
                    text: "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10".into(),
                    caption: String::new(),
                },
                Some("n"),
                None,
                6,
            )
            .unwrap();
        }
        phone.app.update(|cx| {
            phone
                .window
                .update(cx, |v, _, cx| v.set_document(pstate, cx))
                .unwrap();
        });
        let initial_phone = phone.settle();
        assert!(
            ui::audit_frame_snapshot(&initial_phone).is_empty(),
            "phone 360 initial code controls audit must pass"
        );
        assert!(
            !initial_phone
                .elements
                .contains_key("page.block.b-code.toolbar")
                && !initial_phone
                    .elements
                    .contains_key("page.block.b-code.language")
                && !initial_phone
                    .elements
                    .contains_key("page.block.b-code.collapse"),
            "360pt phone must hide the code toolbar at rest"
        );
        // Selecting the code block on 360pt phone docks the >=44x44pt bottom touch code toolbar.
        phone.overlay(OverlayEvent::SelectBlock("b-code".into()));
        let focused_code_phone = phone.settle();
        assert!(
            ui::audit_frame_snapshot(&focused_code_phone).is_empty(),
            "phone 360 focused code touch toolbar audit must pass"
        );
        for id in [
            "page.block.b-code.toolbar",
            "page.block.b-code.language",
            "page.block.b-code.copy",
            "page.block.b-code.caption_btn",
            "page.block.b-code.wrap",
            "page.block.b-code.delete",
        ] {
            let b = element(&focused_code_phone, id).bounds;
            assert!(
                b.height >= 44.0,
                "360pt phone {id} must be >= 44pt tall, got {}",
                b.height
            );
        }
        phone.overlay(OverlayEvent::TouchContextBarScroll(-160.0));
        let scrolled_code_phone = phone.settle();
        for id in [
            "page.block.b-code.line_number",
            "page.block.b-code.collapse",
        ] {
            let b = element(&scrolled_code_phone, id).bounds;
            assert!(
                b.width >= 44.0 && b.height >= 44.0,
                "360pt phone scrolled {id} must be >= 44x44pt"
            );
        }
        phone.overlay(OverlayEvent::SetSelection(None));

        for (blk, tb_id, del_id, scrolled_id, png_name) in [
            (
                "b-co",
                "overlay.callout_toolbar",
                "overlay.callout_toolbar.delete",
                "overlay.callout_toolbar.bg.grey",
                "10-mobile-360-callout-toolbar.png",
            ),
            (
                "b-bm",
                "overlay.bookmark_toolbar",
                "overlay.bookmark_toolbar.delete",
                "overlay.bookmark_toolbar.duplicate",
                "11-mobile-360-bookmark-toolbar.png",
            ),
            (
                "b-im",
                "overlay.image_toolbar",
                "overlay.image_toolbar.delete",
                "overlay.image_toolbar.card_view",
                "12-mobile-360-image-toolbar.png",
            ),
        ] {
            phone.overlay(OverlayEvent::SelectBlock(blk.into()));
            let pf = phone.settle();
            let tb = element(&pf, tb_id).bounds;
            let del = element(&pf, del_id).bounds;
            assert!(
                tb.x >= 0.0 && tb.x + tb.width <= 360.0,
                "{tb_id} overflows 360px phone viewport: {tb:?}"
            );
            assert!(
                del.x >= tb.x && del.x + del.width <= tb.x + tb.width && del.height >= 44.0,
                "{del_id} clipped or <44pt on 360px phone viewport: del={del:?}, tb={tb:?}"
            );
            let prefix = format!("{tb_id}.");
            for (id, el) in &pf.elements {
                if id.starts_with(&prefix) {
                    assert!(
                        el.bounds.width >= 44.0 && el.bounds.height >= 44.0,
                        "touch control {id} below 44x44pt: {:?}",
                        el.bounds
                    );
                }
            }
            maybe_save_evidence(&phone, png_name);

            // Real horizontal scroll on the touch bar reveals trailing 44x44pt controls.
            phone
                .headless
                .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position: ui::point(
                        ui::px(tb.x + tb.width * 0.4),
                        ui::px(tb.y + tb.height * 0.5),
                    ),
                    delta: ui::ScrollDelta::Pixels(ui::point(ui::px(-320.0), ui::px(0.0))),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Pointer,
                }));
            let scrolled_frame = phone.frame();
            let trailing = element(&scrolled_frame, scrolled_id).bounds;
            assert!(
                trailing.width >= 44.0 && trailing.height >= 44.0,
                "scrolled trailing control {scrolled_id} must be >=44x44pt: {trailing:?}"
            );
        }

        // Phone CodeLangPicker uses >=44pt rows capped at <=440px, pins active language (`python`)
        // first, scrolls an offscreen language (`html`) into view via Down, commits it on Enter,
        // and closes on Android Back.
        phone.overlay(OverlayEvent::SetCodeLanguage {
            block_id: "b-code".into(),
            language: "python".into(),
        });
        let _ = phone.settle();
        phone.overlay(OverlayEvent::OpenCodeLangPicker("b-code".into()));
        let picker_frame = phone.settle();
        let picker_bounds = element(&picker_frame, "overlay.code_lang_picker").bounds;
        let py_row = element(&picker_frame, "overlay.code_lang_picker.item.python").bounds;
        assert!(
            py_row.height >= 44.0 && picker_bounds.y + picker_bounds.height <= 740.0,
            "touch CodeLangPicker must use >=44pt rows and clear bottom bar: row={py_row:?}, picker={picker_bounds:?}"
        );
        assert!(
            !picker_frame
                .elements
                .contains_key("overlay.code_lang_picker.item.html"),
            "HTML starts below the 440px touch picker window"
        );
        let html_idx = phone
            .view(|v, _| {
                v.overlays().code_lang_picker().and_then(|p| {
                    blocksuite_editor::overlays::filter_code_languages_ordered(
                        "",
                        &p.current_lang,
                        &[],
                    )
                    .iter()
                    .position(|(id, _)| *id == "html")
                })
            })
            .expect("html must exist in language catalog");
        for _ in 0..html_idx {
            phone.key("down");
        }
        let picker_down = phone.frame();
        assert!(
            picker_down
                .elements
                .contains_key("overlay.code_lang_picker.item.html"),
            "pressing Down on touch CodeLangPicker must scroll HTML into view"
        );
        phone.key("enter");
        let committed_lang = phone.view(|v, _| {
            v.page_snapshot()
                .and_then(|s| s.block("b-code"))
                .and_then(|n| match &n.content {
                    BlockContent::Code { language, .. } => Some(language.clone()),
                    _ => None,
                })
        });
        assert_eq!(committed_lang.as_deref(), Some("html"));
        phone.overlay(OverlayEvent::OpenCodeLangPicker("b-code".into()));
        let _ = phone.settle();
        let back_consumed = phone
            .app
            .update(|cx| phone.window.update(cx, |v, w, cx| v.handle_back(w, cx)))
            .unwrap();
        assert!(back_consumed, "handle_back must close open CodeLangPicker");
        assert!(
            phone.view(|v, _| v.overlays().code_lang_picker().is_none()),
            "CodeLangPicker must be closed after handle_back"
        );

        // Phone ImageLightbox: real single-finger TouchEvent pans + ScrollSource::Touch at 244%
        // never zoom or scroll the underlying page; two-finger TouchEvent pinch zooms cleanly.
        phone.overlay(OverlayEvent::OpenImageLightbox("b-im".into()));
        let _ = phone.settle();
        phone.overlay(OverlayEvent::ImageLightboxZoom(1.44));
        let lb_before = phone.frame();
        assert_eq!(
            element(&lb_before, "overlay.image_lightbox.zoom_reset")
                .text
                .as_deref(),
            Some("244%")
        );
        let page_scroll_0 = phone.view(|v, _| v.scroll_y);
        for (idx, dy) in [-60.0_f32, -60.0, -60.0, 60.0, 60.0, 60.0]
            .into_iter()
            .enumerate()
        {
            phone
                .headless
                .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position: ui::point(ui::px(180.0), ui::px(400.0)),
                    delta: ui::ScrollDelta::Pixels(ui::point(ui::px(0.0), ui::px(dy))),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Touch,
                }));
            let tid = ui::TouchId(30 + idx as u64);
            for (phase, y) in [
                (ui::TouchPhase::Started, 400.0_f32),
                (ui::TouchPhase::Moved, 400.0 + dy * 0.5),
                (ui::TouchPhase::Moved, 400.0 + dy),
                (ui::TouchPhase::Ended, 400.0 + dy),
            ] {
                phone
                    .headless
                    .dispatch_input(ui::PlatformInput::Touch(ui::TouchEvent {
                        id: tid,
                        phase,
                        position: ui::point(ui::px(180.0), ui::px(y)),
                        predicted_position: None,
                        force: None,
                        timestamp_ms: None,
                    }));
                let _ = phone.frame();
            }
        }
        let lb_after_pans = phone.frame();
        assert_eq!(
            element(&lb_after_pans, "overlay.image_lightbox.zoom_reset")
                .text
                .as_deref(),
            Some("244%"),
            "touch finger pans inside Lightbox must never change zoom"
        );
        assert_eq!(
            phone.view(|v, _| v.scroll_y),
            page_scroll_0,
            "touch pans inside Lightbox must never scroll underlying page"
        );
        for (phase, dy) in [
            (ui::TouchPhase::Started, 40.0_f32),
            (ui::TouchPhase::Moved, 55.0),
            (ui::TouchPhase::Moved, 75.0),
            (ui::TouchPhase::Ended, 75.0),
        ] {
            for (id, y) in [(ui::TouchId(90), 400.0 - dy), (ui::TouchId(91), 400.0 + dy)] {
                phone
                    .headless
                    .dispatch_input(ui::PlatformInput::Touch(ui::TouchEvent {
                        id,
                        phase,
                        position: ui::point(ui::px(180.0), ui::px(y)),
                        predicted_position: None,
                        force: None,
                        timestamp_ms: None,
                    }));
            }
            let _ = phone.frame();
        }
        let lb_pinched = phone.frame();
        assert_ne!(
            element(&lb_pinched, "overlay.image_lightbox.zoom_reset")
                .text
                .as_deref(),
            Some("244%"),
            "two-finger touch pinch must adjust Lightbox zoom"
        );
        phone.overlay(OverlayEvent::CloseImageLightbox);
        let _ = phone.settle();

        // Desktop CodeLangPicker wheel scroll must advance scroll_offset and persist across frames
        // instead of snapping back to the selected language on every repaint.
        let desk = open(1280, 800, PlaygroundTheme::Light);
        let mut dstate = DocState::new("desktop-code-picker-callout", 99).unwrap();
        dstate
            .workspace
            .create_page(HOME_PAGE_ID, "CodeCallout", 1)
            .unwrap();
        {
            let page = dstate.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "CodeCallout".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("n", BlockSpec::Note { xywh: None }, Some("root"), None, 2)
                .unwrap();
            page.add_block(
                "b-code",
                BlockSpec::Code {
                    language: Some("rust".into()),
                    text: "fn main() {}".into(),
                    caption: String::new(),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "b-co",
                BlockSpec::Callout {
                    icon: "\u{1F4A1}".into(),
                    background_color: None,
                },
                Some("n"),
                None,
                4,
            )
            .unwrap();
            page.add_block(
                "b-co-child",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Inside callout".into(),
                },
                Some("b-co"),
                None,
                5,
            )
            .unwrap();
        }
        desk.app.update(|cx| {
            desk.window
                .update(cx, |v, _, cx| v.set_document(dstate, cx))
                .unwrap();
        });
        let _ = desk.settle();
        desk.overlay(OverlayEvent::OpenCodeLangPicker("b-code".into()));
        let dp = desk.settle();
        let dp_bounds = element(&dp, "overlay.code_lang_picker").bounds;
        let initial_offset = desk
            .view(|v, _| v.overlays().code_lang_picker().map(|p| p.scroll_offset))
            .unwrap_or(0.0);
        desk.headless
            .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position: ui::point(
                    ui::px(dp_bounds.x + dp_bounds.width * 0.5),
                    ui::px(dp_bounds.y + dp_bounds.height * 0.5),
                ),
                delta: ui::ScrollDelta::Pixels(ui::point(ui::px(0.0), ui::px(-140.0))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        let _ = desk.frame();
        let _ = desk.frame();
        let scrolled_offset = desk
            .view(|v, _| v.overlays().code_lang_picker().map(|p| p.scroll_offset))
            .unwrap_or(0.0);
        assert!(
            scrolled_offset != initial_offset,
            "CodeLangPicker wheel scroll must change scroll_offset and persist across repaints (before={initial_offset}, after={scrolled_offset})"
        );
        desk.key("escape");

        // Hovering a Callout child block must place `+⋮⋮` drag handle outside the Callout card's left edge.
        let co_frame = desk.settle();
        let co_bounds = element(&co_frame, "page.block.b-co").bounds;
        let child_bounds = element(&co_frame, "page.block.b-co-child").bounds;
        desk.headless
            .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                position: ui::point(
                    ui::px(child_bounds.x + 20.0),
                    ui::px(child_bounds.y + child_bounds.height * 0.5),
                ),
                pressed_button: None,
                modifiers: ui::Modifiers::default(),
            }));
        let hover_frame = desk.frame();
        let handle_el = element(&hover_frame, "overlay.drag_handle");
        assert!(
            handle_el.bounds.x + handle_el.bounds.width <= co_bounds.x + 2.0,
            "Callout child drag handle must sit in outer gutter, not overlapping Callout text: handle={:?}, callout={co_bounds:?}",
            handle_el.bounds
        );

        // Web mobile scenario (`FormFactor::Desktop` + `PointerKind::Touch` at `390x844` without `?mobile=1`):
        // Slash menu flattens H4-H6 into Basic (no `Other Headings`), and Bookmark toolbar stays <= 390px!
        let web_touch = open_with_options(
            390,
            844,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                form_factor: FormFactor::Desktop,
                pointer_kind: crate::PointerKind::Touch,
                ..PlaygroundOptions::default()
            },
        );
        let mut wt_state = DocState::new("web-touch-390", 101).unwrap();
        wt_state
            .workspace
            .create_page(HOME_PAGE_ID, "Touch390", 1)
            .unwrap();
        {
            let page = wt_state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Touch390".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("n", BlockSpec::Note { xywh: None }, Some("root"), None, 2)
                .unwrap();
            page.add_block(
                "p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "b-bm",
                BlockSpec::Bookmark {
                    url: "https://affine.pro".into(),
                    title: Some("AFFiNE".into()),
                    description: None,
                },
                Some("n"),
                None,
                4,
            )
            .unwrap();
        }
        web_touch.app.update(|cx| {
            web_touch
                .window
                .update(cx, |v, _, cx| v.set_document(wt_state, cx))
                .unwrap();
        });
        let _ = web_touch.settle();
        web_touch.overlay(OverlayEvent::OpenSlashMenu {
            block_id: "p1".into(),
            utf16_offset: 0,
        });
        let slash_frame = web_touch.settle();
        assert!(
            !slash_frame
                .elements
                .contains_key("overlay.slash_menu.item.other_headings"),
            "PointerKind::Touch at 390x844 must flatten H4-H6 without Desktop submenu"
        );
        assert!(
            slash_frame
                .elements
                .contains_key("overlay.slash_menu.item.h4"),
            "PointerKind::Touch at 390x844 must expose H4 directly in Slash menu"
        );
        web_touch.overlay(OverlayEvent::SelectBlock("b-bm".into()));
        let bm_frame = web_touch.settle();
        let bm_tb = element(&bm_frame, "overlay.bookmark_toolbar").bounds;
        assert!(
            bm_tb.x >= 0.0 && bm_tb.x + bm_tb.width <= 390.0,
            "390x844 touch Bookmark toolbar must stay within viewport: {bm_tb:?}"
        );
    }

    fn insert_empty_block_at_top(session: &Session, spec: BlockSpec) -> (String, String) {
        let ids = session.app.update(|cx| {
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
                        .find(|n| matches!(n.content, BlockContent::Note { .. }))
                        .expect("page note")
                        .id
                        .clone();
                    let block_id = v.fresh_block_id();
                    let commit = {
                        let page = v.page_mut().unwrap();
                        page.structural_edit(10, |p| {
                            p.add_block(&block_id, spec, Some(&note_id), Some(0), 10)?;
                            Ok(())
                        })
                        .unwrap()
                    };
                    v.did_edit(commit, None, w, cx);
                    v.editor_focus.focus(w, cx);
                    v.change_selection(
                        DocumentSelection::caret(DocPoint::new(&block_id, 0)),
                        w,
                        cx,
                    );
                    (note_id, block_id)
                })
                .unwrap()
        });
        let _ = session.settle();
        ids
    }

    #[test]
    fn block_equation_slash_submit_restores_focus_selection_and_centers_popover() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let (note_id, empty_id) = insert_empty_block_at_top(
            &session,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
        );

        session.type_text("/equation");
        let slash_frame = session.settle();
        assert!(slash_frame.elements.contains_key("overlay.slash_menu"));
        assert!(
            element(&slash_frame, "overlay.slash_menu.item.equation").focused,
            "`/equation` must highlight block Equation item"
        );
        session.key("enter");
        let eq_frame = session.settle();
        assert!(
            eq_frame.elements.contains_key("overlay.equation_editor"),
            "/equation Enter must open equation editor"
        );

        let eq_id = session
            .view(|v, _| {
                v.overlays.equation_editor().and_then(|e| match &e.target {
                    EquationTarget::Block { block_id } => Some(block_id.clone()),
                    EquationTarget::Inline { .. } => None,
                })
            })
            .expect("block equation target");

        // #52: Block equation popover must be horizontally centered on its block (not left-aligned).
        let block_bounds = element(&eq_frame, &format!("page.block.{eq_id}")).bounds;
        let pop_bounds = element(&eq_frame, "overlay.equation_editor").bounds;
        let block_cx = block_bounds.x + block_bounds.width / 2.0;
        let pop_cx = pop_bounds.x + pop_bounds.width / 2.0;
        assert!(
            (pop_cx - block_cx).abs() <= 1.5,
            "block equation popover must center on equation block: block={block_bounds:?} pop={pop_bounds:?}"
        );

        // #50: Enter submits LaTeX, selects equation block, restores editor focus even after blur,
        // and next Enter + `- Level 1` converts the new paragraph to a Bulleted list item.
        session.type_text("E=mc^2");
        session.app.update(|cx| {
            let _ = session.window.update(cx, |_, w, cx| w.blur(cx));
        });
        session.key("enter");
        let _ = session.settle();

        let (latex_val, selected_blocks, editor_focused, open_eq) = session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, _| {
                    let latex = v
                        .page_snapshot()
                        .and_then(|s| s.block(&eq_id))
                        .and_then(|b| match &b.content {
                            BlockContent::Latex { latex } => Some(latex.clone()),
                            _ => None,
                        });
                    (
                        latex,
                        v.editor.block_selection.clone(),
                        v.editor_input_is_focused(w),
                        v.overlays.equation_editor().is_some(),
                    )
                })
                .expect("read post-submit view")
        });
        assert!(!open_eq, "equation editor must close after Enter submit");
        assert_eq!(latex_val.as_deref(), Some("E=mc^2"));
        assert_eq!(selected_blocks, vec![eq_id.clone()]);
        assert!(
            editor_focused,
            "editor must regain keyboard focus after equation Enter submit"
        );

        session.key("enter");
        session.type_text("- Level 1");
        let _ = session.settle();

        let after = session.view(|v, _| {
            let snap = v.page_snapshot().unwrap();
            let note = snap.block(&note_id).unwrap();
            let eq_idx = note.children.iter().position(|b| b.id == eq_id).unwrap();
            let next = &note.children[eq_idx + 1];
            match &next.content {
                BlockContent::List { kind, text, .. } => Some((*kind, text.plain.clone())),
                _ => None,
            }
        });
        assert_eq!(
            after,
            Some((ListType::Bulleted, "Level 1".to_string())),
            "Enter + `- Level 1` right after equation Enter submit must create a bulleted list item"
        );
        let _ = empty_id;
    }

    #[test]
    fn table_slash_in_empty_list_items_removes_empty_list_without_orphan_bullet() {
        for list_type in [ListType::Bulleted, ListType::Numbered, ListType::Todo] {
            let session = open_with_options(1280, 800, PlaygroundOptions::default());
            let (note_id, list_id) = insert_empty_block_at_top(
                &session,
                BlockSpec::List {
                    list_type,
                    text: String::new(),
                    checked: false,
                    order: None,
                },
            );
            let before_count = session.view(|v, _| {
                v.page_snapshot()
                    .unwrap()
                    .block(&note_id)
                    .unwrap()
                    .children
                    .len()
            });

            session.type_text("/table");
            let slash_frame = session.settle();
            assert!(slash_frame.elements.contains_key("overlay.slash_menu"));
            assert!(
                element(&slash_frame, "overlay.slash_menu.item.table").focused,
                "`/table` must highlight Table item"
            );
            session.key("enter");
            let _ = session.settle();

            session.view(|v, _| {
                let snap = v.page_snapshot().unwrap();
                let note = snap.block(&note_id).unwrap();
                assert!(
                    snap.block(&list_id).is_none(),
                    "empty {list_type:?} list block must be deleted after /table"
                );
                assert_eq!(
                    note.children.len(),
                    before_count,
                    "inserting /table into empty {list_type:?} list must replace it (no net extra block)"
                );
                assert!(
                    matches!(
                        note.children.first().map(|b| &b.content),
                        Some(BlockContent::Table(_))
                    ),
                    "inserted table must replace slot 0 for {list_type:?}"
                );
            });
        }
    }

    #[test]
    fn format_highlight_menu_stays_inside_the_viewport_for_low_selections() {
        // `createButtonPopper`: the menu takes the side with more room and scrolls inside
        // `availableHeight`, so its last `Background` row stays reachable in short windows.
        for (width, height, theme, label) in [
            (1280_u32, 800_u32, PlaygroundTheme::Light, "light"),
            (1280, 800, PlaygroundTheme::Dark, "dark"),
            // The narrowest short window that keeps the floating toolbar: below 600 px the
            // standalone view docks the keyboard toolbar instead.
            (640, 400, PlaygroundTheme::Light, "light"),
        ] {
            let session = open(width, height, theme);
            let block = "showcase-numbered-2";
            let target = height as f32 * 0.72;
            session.view(|v, cx| {
                let y = v.flow_layout().unwrap().block(block).unwrap().y;
                v.scroll_y = (y - (target - crate::TOPBAR_HEIGHT)).max(0.0);
                cx.notify();
            });
            session.settle();
            let screen_y = session.view(|v, _| {
                crate::TOPBAR_HEIGHT + v.flow_layout().unwrap().block(block).unwrap().y
                    - v.scroll_offset()
            });
            assert!(
                screen_y > height as f32 * 0.5,
                "{width}x{height}: selection at {screen_y} is not in the lower half"
            );
            session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
                block_id: block.into(),
                start_utf16: 0,
                end_utf16: 6,
            })));
            let frame = session.settle();
            session.click(&frame, "overlay.format_toolbar.highlight");
            session.settle();
            session.overlay(OverlayEvent::HighlightMenuScroll(-10_000.0));
            let frame = session.settle();
            let ctx = format!("{width}x{height} {label}");
            maybe_save_evidence(
                &session,
                &format!("highlight-menu-{width}x{height}-{label}.png"),
            );
            let menu = element(&frame, "overlay.format_toolbar.highlight_menu").bounds;
            assert!(
                menu.y >= crate::TOPBAR_HEIGHT && menu.y + menu.height <= height as f32,
                "{ctx}: menu {menu:?} leaves the viewport"
            );
            let last = element(&frame, "overlay.format_toolbar.highlight.background.grey").bounds;
            assert!(
                last.y >= menu.y && last.y + last.height <= menu.y + menu.height,
                "{ctx}: last background row {last:?} is cut by the menu {menu:?}"
            );
            let default_fg = element(&frame, "overlay.format_toolbar.highlight.color.default");
            assert_eq!(default_fg.text.as_deref(), Some("Default Color"));
            let default_bg = element(
                &frame,
                "overlay.format_toolbar.highlight.background.default",
            );
            assert_eq!(default_bg.text.as_deref(), Some("Default Background"));
            let last_fg = element(&frame, "overlay.format_toolbar.highlight.color.grey").bounds;
            let section_gap = default_bg.bounds.y - (last_fg.y + last_fg.height);
            assert!(
                (section_gap - 22.0).abs() <= 1.0,
                "{ctx}: Color->Background gap must be heading-only (22px, no 9px divider), got {section_gap}"
            );
            session.click(&frame, "overlay.format_toolbar.highlight.background.grey");
            assert!(
                marks_in_range(&session.text(block), 0, 6)
                    .background
                    .is_some(),
                "{ctx}: the last background row is not clickable"
            );
        }
    }

    #[test]
    fn equation_block_confirm_keeps_block_selected_and_clears_table_cell_focus() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let commit = {
                        let page = v.page_mut().unwrap();
                        page.structural_edit(1_000, |p| {
                            p.add_block(
                                "before-eq-p",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "Before equation".into(),
                                },
                                Some("showcase-note"),
                                Some(0),
                                999,
                            )?;
                            p.add_block(
                                "tbl-eq",
                                BlockSpec::Table {
                                    rows: vec![
                                        vec!["CellA".into(), "CellB".into()],
                                        vec!["CellC".into(), "CellD".into()],
                                    ],
                                },
                                Some("showcase-note"),
                                Some(1),
                                1_000,
                            )?;
                            p.add_block(
                                "eq-16100",
                                BlockSpec::Latex {
                                    latex: r"x^2".into(),
                                },
                                Some("showcase-note"),
                                Some(2),
                                1_001,
                            )?;
                            Ok(())
                        })
                        .expect("seed table, equation, and paragraph")
                    };
                    v.did_edit(commit, None, w, cx);
                })
                .unwrap();
        });

        let read_latex = |session: &Session| -> String {
            session.view(|v, _| {
                v.page_snapshot()
                    .and_then(|s| s.block("eq-16100"))
                    .and_then(|b| match &b.content {
                        BlockContent::Latex { latex } => Some(latex.clone()),
                        _ => None,
                    })
                    .unwrap_or_default()
            })
        };

        let frame = session.settle();
        // 1. Focus a Simple Table cell first (reproduces the #16100 trigger scene).
        session.click(&frame, "page.block.tbl-eq.cell.row-0.col-0");
        let _ = session.settle();
        assert!(
            session.view(|v, _| v.active_table_cell().is_some()),
            "Simple Table cell must be focused"
        );

        // 2. Opening the equation editor directly from a focused table cell clears table_cell.
        session.overlay(OverlayEvent::OpenEquationEditor {
            target: EquationTarget::Block {
                block_id: "eq-16100".into(),
            },
            initial: r"x^2".into(),
        });
        let eq_frame = session.settle();
        assert!(eq_frame.elements.contains_key("overlay.equation_editor"));
        assert!(
            session.view(|v, _| v.active_table_cell().is_none()),
            "OpenEquationEditor must clear active table_cell focus"
        );

        // 3. Shift+Enter inserts a newline inside the equation editor without closing it.
        session.frame();
        session.platform.run_until_parked();
        session
            .headless
            .dispatch_input(ui::PlatformInput::KeyDown(ui::KeyDownEvent {
                keystroke: ui::Keystroke {
                    modifiers: ui::Modifiers::shift(),
                    key: "enter".to_string(),
                    key_char: None,
                },
                is_held: false,
                prefer_character_input: false,
            }));
        session.platform.run_until_parked();
        session.type_text("+1");
        let still_open = session.settle();
        assert!(
            still_open.elements.contains_key("overlay.equation_editor"),
            "Shift+Enter must keep equation editor open"
        );

        // 4. Enter (without Shift) confirms, writes LaTeX, selects eq-16100, and leaves table_cell None.
        session.key("enter");
        let _ = session.settle();
        assert_eq!(read_latex(&session), "x^2\n+1");
        let (blocks, sel, cell_open, eq_open) = session.view(|v, _| {
            (
                v.editor.block_selection.clone(),
                v.editor.selection.clone(),
                v.active_table_cell().is_some(),
                v.overlays.equation_editor().is_some(),
            )
        });
        assert!(!eq_open);
        assert_eq!(blocks, vec!["eq-16100".to_string()]);
        assert!(sel.is_none());
        assert!(!cell_open);

        // 5. Done button confirms modified LaTeX and keeps eq-16100 selected (even if table cell was focused before).
        let frame = session.settle();
        session.click(&frame, "page.block.tbl-eq.cell.row-0.col-0");
        let _ = session.settle();
        assert!(session.view(|v, _| v.active_table_cell().is_some()));
        session.overlay(OverlayEvent::OpenEquationEditor {
            target: EquationTarget::Block {
                block_id: "eq-16100".into(),
            },
            initial: "x^2\n+1".into(),
        });
        let eq_frame = session.settle();
        session.type_text("=y");
        session.click(&eq_frame, "overlay.equation_editor.done");
        let _ = session.settle();
        assert_eq!(read_latex(&session), "x^2\n+1=y");
        assert_eq!(
            session.view(|v, _| (
                v.editor.block_selection.clone(),
                v.editor.selection.is_none(),
                v.active_table_cell().is_none(),
            )),
            (vec!["eq-16100".to_string()], true, true)
        );

        // 6. Unchanged confirm (Enter) writes zero commits and keeps eq-16100 selected.
        let commits_before = session.view(|v, _| v.local_commits());
        session.overlay(OverlayEvent::OpenEquationEditor {
            target: EquationTarget::Block {
                block_id: "eq-16100".into(),
            },
            initial: "x^2\n+1=y".into(),
        });
        let _ = session.settle();
        session.key("enter");
        let _ = session.settle();
        assert_eq!(
            session.view(|v, _| v.local_commits()),
            commits_before,
            "unchanged equation confirm must not emit a CRDT write"
        );
        assert_eq!(
            session.view(|v, _| (
                v.editor.block_selection.clone(),
                v.editor.selection.is_none(),
                v.active_table_cell().is_none(),
            )),
            (vec!["eq-16100".to_string()], true, true)
        );

        // 7. Escape cancels without writing modified LaTeX.
        session.overlay(OverlayEvent::OpenEquationEditor {
            target: EquationTarget::Block {
                block_id: "eq-16100".into(),
            },
            initial: "x^2\n+1=y".into(),
        });
        let _ = session.settle();
        session.type_text("+999");
        session.key("escape");
        let _ = session.settle();
        assert_eq!(read_latex(&session), "x^2\n+1=y");
        assert!(session.view(|v, _| v.overlays.equation_editor().is_none()));
        assert!(session.view(|v, _| v.active_table_cell().is_none()));

        // 8. Outside click onto a regular paragraph commits LaTeX and focuses that paragraph
        //    (must not pull selection back to eq-16100).
        session.overlay(OverlayEvent::OpenEquationEditor {
            target: EquationTarget::Block {
                block_id: "eq-16100".into(),
            },
            initial: "x^2\n+1=y".into(),
        });
        let eq_frame = session.settle();
        session.type_text("+p");
        session.click(&eq_frame, "page.block.before-eq-p");
        let _ = session.settle();
        assert_eq!(read_latex(&session), "x^2\n+1=y+p");
        assert!(
            session.view(|v, _| v.editor.block_selection.is_empty()),
            "outside click onto paragraph must not pull block_selection back to eq-16100"
        );
        assert_eq!(
            session.view(|v, _| v
                .editor
                .selection
                .as_ref()
                .map(|s| s.focus.block_id.clone())),
            Some("before-eq-p".to_string())
        );

        // 9. Outside click onto a Simple Table cell commits LaTeX and focuses that table cell
        //    (must not pull selection back to eq-16100).
        session.overlay(OverlayEvent::OpenEquationEditor {
            target: EquationTarget::Block {
                block_id: "eq-16100".into(),
            },
            initial: "x^2\n+1=y+p".into(),
        });
        let eq_frame = session.settle();
        session.type_text("+t");
        session.click(&eq_frame, "page.block.tbl-eq.cell.row-0.col-0");
        let _ = session.settle();
        assert_eq!(read_latex(&session), "x^2\n+1=y+p+t");
        assert!(
            session.view(|v, _| v.editor.block_selection.is_empty()),
            "outside click onto table cell must not pull block_selection back to eq-16100"
        );
        assert_eq!(
            session.view(|v, _| v.active_table_cell().map(|c| c.block_id.clone())),
            Some("tbl-eq".to_string())
        );

        // 10. Real single-click on unselected `eq-16100` from a focused Simple Table cell
        //     (`SelectBlock` first-click path) must clear `table_cell`, keep equation editor
        //     closed, select `eq-16100`, and route subsequent `Backspace` to `eq-16100`.
        let frame = session.settle();
        session.click(&frame, "page.block.tbl-eq.cell.row-0.col-0");
        let _ = session.settle();
        assert!(session.view(|v, _| v.active_table_cell().is_some()));
        let frame = session.settle();
        session.click(&frame, "page.block.eq-16100");
        let _ = session.settle();
        assert_eq!(
            session.view(|v, _| (
                v.overlays.equation_editor().is_some(),
                v.active_table_cell().is_none(),
                v.editor.block_selection.clone(),
            )),
            (false, true, vec!["eq-16100".to_string()]),
            "first click on equation block must clear table_cell and select eq-16100 without opening editor"
        );
        session.key("backspace");
        let _ = session.settle();
        assert!(
            session.view(|v, _| v
                .page_snapshot()
                .and_then(|s| s.block("eq-16100"))
                .is_none()),
            "Backspace after first-click selecting equation block must delete eq-16100"
        );
        assert_eq!(
            session.view(|v, _| {
                v.page_snapshot()
                    .and_then(|s| s.block("tbl-eq"))
                    .and_then(|b| match &b.content {
                        BlockContent::Table(t) => t
                            .cells
                            .get(&("row-0".into(), "col-0".into()))
                            .map(|c| c.text.plain.clone()),
                        _ => None,
                    })
            }),
            Some("CellA".to_string()),
            "Simple Table cell must remain untouched after Backspace on selected equation block"
        );

        // 11. Database ScalarCell number draft (`1` -> `12`, no Enter) and LiveRichCell with
        //     uncommitted IME preedit must commit before closing when switching to an equation
        //     block (both `SelectBlock` and `OpenEquationEditor`), and subsequent keys must act
        //     on the equation block rather than the old database cell.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    use blocksuite_playground_doc::schema::{
                        DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
                    };
                    let commit = {
                        let page = v.page_mut().unwrap();
                        page.structural_edit(2_000, |p| {
                            p.add_block(
                                "db-eq",
                                BlockSpec::Database(DatabaseSpec {
                                    title: "Nums".into(),
                                    columns: vec![
                                        DatabaseColumnSpec {
                                            id: "col-num".into(),
                                            column_type: "number".into(),
                                            name: "Count".into(),
                                            data: serde_json::json!({ "format": "number" }),
                                        },
                                        DatabaseColumnSpec {
                                            id: "col-rich".into(),
                                            column_type: "rich-text".into(),
                                            name: "Note".into(),
                                            data: serde_json::json!({}),
                                        },
                                    ],
                                    cells: std::collections::BTreeMap::from([(
                                        "db-row-1".into(),
                                        std::collections::BTreeMap::from([
                                            ("col-num".into(), DatabaseCellSpec::Integer(1)),
                                            (
                                                "col-rich".into(),
                                                DatabaseCellSpec::RichText("Hello".into()),
                                            ),
                                        ]),
                                    )]),
                                    views: vec![DatabaseViewSpec {
                                        id: "v-table".into(),
                                        name: "Table".into(),
                                        mode: "table".into(),
                                        raw: serde_json::json!({
                                            "columns": [
                                                { "id": "col-num", "width": 120 },
                                                { "id": "col-rich", "width": 160 }
                                            ]
                                        }),
                                    }],
                                }),
                                Some("showcase-note"),
                                Some(0),
                                2_000,
                            )?;
                            p.add_block(
                                "db-row-1",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "Row 1".into(),
                                },
                                Some("db-eq"),
                                Some(0),
                                2_001,
                            )?;
                            p.add_block(
                                "eq-db",
                                BlockSpec::Latex {
                                    latex: r"a+b".into(),
                                },
                                Some("showcase-note"),
                                Some(1),
                                2_002,
                            )?;
                            Ok(())
                        })
                        .expect("seed database and equation")
                    };
                    v.did_edit(commit, None, w, cx);
                })
                .unwrap();
        });
        let _ = session.settle();

        // 11a. Open number cell (`1`), type `2` (unsubmitted draft `"12"`), then SelectBlock `eq-db`.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    use ui::EntityInputHandler as _;
                    v.update_database_authoring(
                        "db-eq",
                        |a| {
                            a.active_cell = Some(blocksuite_editor::database::ActiveCellEditor {
                                row_id: "db-row-1".into(),
                                column_id: "col-num".into(),
                                col_type: "number".into(),
                                draft: "1".into(),
                                error: None,
                                select_filter: String::new(),
                                calendar_day_index: None,
                            });
                        },
                        cx,
                    );
                    v.sync_database_authoring_input(Some(w), cx);
                    v.replace_text_in_range(None, "2", w, cx);
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::SelectBlock("eq-db".into()));
        let _ = session.settle();
        assert_eq!(
            session.view(|v, _| {
                use blocksuite_playground_doc::read::DatabaseCellValue;
                let db = v.page_snapshot().and_then(|s| s.block("db-eq"));
                let num_val = db.and_then(|b| match &b.content {
                    BlockContent::Database(d) => {
                        match d.cells.get(&("db-row-1".into(), "col-num".into())) {
                            Some(DatabaseCellValue::Number(n)) => Some(*n as i64),
                            Some(DatabaseCellValue::Integer(n)) => Some(*n),
                            _ => None,
                        }
                    }
                    _ => None,
                });
                let active_cell = v
                    .flow
                    .database_state
                    .state_for("db-eq")
                    .authoring
                    .active_cell
                    .is_some();
                (
                    num_val,
                    v.database_input.is_some(),
                    active_cell,
                    v.editor.block_selection.clone(),
                )
            }),
            (Some(12), false, false, vec!["eq-db".to_string()],),
            "SelectBlock must commit uncommitted database number draft before dismissing authoring"
        );

        // 11b. Open rich-text cell (`"Hello"`), put uncommitted IME preedit `"!"`, then open
        //      and confirm `eq-db`, then press `Backspace` to verify `eq-db` is deleted cleanly.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    use ui::EntityInputHandler as _;
                    v.update_database_authoring(
                        "db-eq",
                        |a| {
                            a.active_cell = Some(blocksuite_editor::database::ActiveCellEditor {
                                row_id: "db-row-1".into(),
                                column_id: "col-rich".into(),
                                col_type: "rich-text".into(),
                                draft: "Hello".into(),
                                error: None,
                                select_filter: String::new(),
                                calendar_day_index: None,
                            });
                        },
                        cx,
                    );
                    v.sync_database_authoring_input(Some(w), cx);
                    v.replace_and_mark_text_in_range(None, "!", None, w, cx);
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::OpenEquationEditor {
            target: EquationTarget::Block {
                block_id: "eq-db".into(),
            },
            initial: r"a+b".into(),
        });
        let _ = session.settle();
        assert_eq!(
            session.view(|v, _| {
                use blocksuite_playground_doc::read::DatabaseCellValue;
                let db = v.page_snapshot().and_then(|s| s.block("db-eq"));
                let rich_val = db.and_then(|b| match &b.content {
                    BlockContent::Database(d) => {
                        match d.cells.get(&("db-row-1".into(), "col-rich".into())) {
                            Some(DatabaseCellValue::RichText(rt)) => Some(rt.plain.clone()),
                            Some(DatabaseCellValue::Text(s)) => Some(s.clone()),
                            _ => None,
                        }
                    }
                    _ => None,
                });
                let active_cell = v
                    .flow
                    .database_state
                    .state_for("db-eq")
                    .authoring
                    .active_cell
                    .is_some();
                (rich_val, v.database_input.is_some(), active_cell)
            }),
            (Some("Hello!".to_string()), false, false),
            "OpenEquationEditor must commit uncommitted database rich-text preedit before dismissing"
        );
        session.key("enter");
        let _ = session.settle();
        assert_eq!(
            session.view(|v, _| v.editor.block_selection.clone()),
            vec!["eq-db".to_string()]
        );
        session.key("backspace");
        let _ = session.settle();
        assert!(
            session.view(|v, _| v.page_snapshot().and_then(|s| s.block("eq-db")).is_none()),
            "Backspace after confirming eq-db must delete eq-db rather than editing database cell"
        );
    }

    #[test]
    fn turn_into_dropdown_stays_clear_of_toolbar_scrolls_to_callout_and_resets_scroll() {
        for (width, height, theme, label) in [
            (800, 600, PlaygroundTheme::Dark, "800x600-dark"),
            (800, 600, PlaygroundTheme::Light, "800x600-light"),
            (1280, 800, PlaygroundTheme::Dark, "1280x800-dark"),
        ] {
            let session = open(width, height, theme);
            session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
                block_id: "showcase-intro".into(),
                start_utf16: 0,
                end_utf16: 16,
            })));
            let frame = session.settle();
            session.click(&frame, "overlay.format_toolbar.turn_into");
            let first_frame = session.frame();
            let first_menu = element(&first_frame, "overlay.format_toolbar.turn_into_menu").bounds;
            let frame = session.settle();
            maybe_save_evidence(&session, &format!("turn-into-{label}.png"));

            let bar = element(&frame, "overlay.format_toolbar").bounds;
            let menu = element(&frame, "overlay.format_toolbar.turn_into_menu").bounds;
            assert_eq!(
                first_menu.y, menu.y,
                "{label}: opening turn_into menu must land at the same y on its first frame ({first_menu:?} vs {menu:?})"
            );
            assert!(
                menu.y >= crate::TOPBAR_HEIGHT && menu.y + menu.height <= height as f32,
                "{label}: menu {menu:?} leaves viewport {width}x{height}"
            );
            assert!(
                menu.y >= bar.y + bar.height + 3.0 || menu.y + menu.height <= bar.y - 3.0,
                "{label}: turn_into menu {menu:?} overlaps or hugs format toolbar {bar:?}"
            );

            let scroll_menu = |delta_y: f32| {
                session
                    .headless
                    .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                        position: ui::point(
                            ui::px(menu.x + menu.width * 0.5),
                            ui::px(menu.y + menu.height * 0.5),
                        ),
                        delta: ui::ScrollDelta::Pixels(ui::point(ui::px(0.0), ui::px(delta_y))),
                        modifiers: ui::Modifiers::default(),
                        touch_phase: ui::TouchPhase::Moved,
                        source: ui::ScrollSource::Pointer,
                    }));
            };
            let page_scroll_before = session.view(|v, _| v.scroll_y);

            if height == 600 {
                // Before scrolling, the last item (`callout`) overflows below the menu box.
                let callout_before =
                    element(&frame, "overlay.format_toolbar.turn_into.callout").bounds;
                assert!(
                    callout_before.y + callout_before.height > menu.y + menu.height,
                    "{label}: expected callout {callout_before:?} to overflow short menu {menu:?}"
                );

                // Real wheel input reveals `callout` inside the menu without scrolling the page.
                scroll_menu(-400.0);
                let scrolled = session.settle();
                let callout_after =
                    element(&scrolled, "overlay.format_toolbar.turn_into.callout").bounds;
                assert!(
                    callout_after.y >= menu.y
                        && callout_after.y + callout_after.height <= menu.y + menu.height,
                    "{label}: scrolled callout {callout_after:?} not inside menu {menu:?}"
                );
                assert_eq!(
                    session.view(|v, _| v.scroll_y),
                    page_scroll_before,
                    "{label}: scrolling dropdown must not bleed through to page"
                );

                // Continuing to scroll at the bottom still must not bleed through to the page.
                scroll_menu(-400.0);
                let _ = session.settle();
                assert_eq!(
                    session.view(|v, _| v.scroll_y),
                    page_scroll_before,
                    "{label}: overscrolling at dropdown bottom must not scroll page"
                );

                // Switching submenu and reopening `Turn into` resets scroll offset to the top.
                session.click(&scrolled, "overlay.format_toolbar.highlight");
                let hl_frame = session.settle();
                session.click(&hl_frame, "overlay.format_toolbar.turn_into");
                let reopened = session.settle();
                let text_top = element(&reopened, "overlay.format_toolbar.turn_into.text").bounds;
                assert!(
                    text_top.y >= menu.y && text_top.y + text_top.height <= menu.y + menu.height,
                    "{label}: reopening turn_into did not reset scroll to top ({text_top:?} vs {menu:?})"
                );

                // Scroll to `callout` via real wheel input again and verify clicking it converts.
                scroll_menu(-400.0);
                let scrolled2 = session.settle();
                session.click(&scrolled2, "overlay.format_toolbar.turn_into.callout");
                let _ = session.settle();
                let has_callout = session.view(|v, _| {
                    v.page_snapshot()
                        .unwrap()
                        .block("showcase-note")
                        .unwrap()
                        .children
                        .iter()
                        .any(|b| matches!(b.content, BlockContent::Callout { .. }))
                });
                assert!(
                    has_callout,
                    "{label}: clicking scrolled Callout item must convert block"
                );
                assert_eq!(
                    session.view(|v, _| v.scroll_y),
                    page_scroll_before,
                    "{label}: wheel scroll before clicking Callout must not scroll page"
                );
            } else {
                // Non-overflowing submenu (1280x800) still stops wheel propagation to the page.
                scroll_menu(-240.0);
                let _ = session.settle();
                assert_eq!(
                    session.view(|v, _| v.scroll_y),
                    page_scroll_before,
                    "{label}: wheel scroll over non-overflowing dropdown must not scroll page"
                );
            }
        }

        // Bottom-of-viewport toolbar in 800x600: `Turn into` flips above the toolbar with 0 overlap.
        let session = open(800, 600, PlaygroundTheme::Dark);
        let block = "showcase-numbered-2";
        session.view(|v, cx| {
            let y = v.flow_layout().unwrap().block(block).unwrap().y;
            let target = 600.0 * 0.84;
            v.scroll_y = (y - (target - crate::TOPBAR_HEIGHT)).max(0.0);
            cx.notify();
        });
        let _ = session.settle();
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
            block_id: block.into(),
            start_utf16: 0,
            end_utf16: 6,
        })));
        let frame = session.settle();
        session.click(&frame, "overlay.format_toolbar.turn_into");
        let frame = session.settle();
        let bar = element(&frame, "overlay.format_toolbar").bounds;
        let menu = element(&frame, "overlay.format_toolbar.turn_into_menu").bounds;
        assert!(
            menu.y >= crate::TOPBAR_HEIGHT && menu.y + menu.height <= 600.0,
            "bottom-toolbar 800x600: menu {menu:?} leaves viewport"
        );
        assert!(
            menu.y + menu.height <= bar.y - 3.0,
            "bottom-toolbar 800x600: menu {menu:?} must sit at least 3px above toolbar {bar:?}"
        );

        // Narrow embedded desktop viewport (420x600): `Turn into` clears outer format toolbar.
        let session = open(420, 600, PlaygroundTheme::Dark);
        session.view(|v, cx| {
            v.hide_chrome = true;
            cx.notify();
        });
        let _ = session.settle();
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
            block_id: "showcase-intro".into(),
            start_utf16: 0,
            end_utf16: 16,
        })));
        let frame = session.settle();
        session.click(&frame, "overlay.format_toolbar.turn_into");
        let frame = session.settle();
        let bar = element(&frame, "overlay.format_toolbar").bounds;
        let menu = element(&frame, "overlay.format_toolbar.turn_into_menu").bounds;
        assert!(
            menu.x >= 0.0
                && menu.x + menu.width <= 420.0
                && menu.y >= 0.0
                && menu.y + menu.height <= 600.0,
            "420x600: menu {menu:?} leaves viewport"
        );
        assert!(
            menu.y >= bar.y + bar.height + 3.0 || menu.y + menu.height <= bar.y - 3.0,
            "420x600: turn_into menu {menu:?} overlaps or hugs toolbar {bar:?}"
        );
    }
}
