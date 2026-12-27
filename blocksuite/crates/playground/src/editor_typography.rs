use ui::{Context, SharedString};

use crate::{EditorFontStyle, PlaygroundView, block_flow::EditorTypography};

impl PlaygroundView {
    pub fn editor_font_style(&self) -> EditorFontStyle {
        self.editor_typography.style()
    }

    pub fn set_editor_font_style(&mut self, style: EditorFontStyle, cx: &mut Context<Self>) {
        if style != self.editor_font_style() {
            self.set_editor_typography(EditorTypography::new(style, self.editor_font_size()), cx);
        }
    }

    pub fn set_editor_typography(&mut self, typography: EditorTypography, cx: &mut Context<Self>) {
        if typography != self.editor_typography {
            #[cfg(not(any(target_family = "wasm", target_os = "ios", target_os = "android")))]
            if typography.style() == EditorFontStyle::Serif
                && self.editor_font_style() != EditorFontStyle::Serif
            {
                Self::register_editor_serif(cx);
            }
            if self
                .edgeless
                .set_note_font_family(typography.custom_family().cloned())
            {
                self.env_rev = self.env_rev.wrapping_add(1);
            }
            self.editor_typography = typography;
            self.layout = None;
            self.images.discard_dirty_tracking();
            cx.notify();
        }
    }

    pub fn editor_font_size(&self) -> f32 {
        self.editor_typography.size_px()
    }

    pub fn set_editor_font_size(&mut self, size_px: f32, cx: &mut Context<Self>) {
        let typography = self.editor_typography.clone().with_size(size_px);
        self.set_editor_typography(typography, cx);
    }

    pub fn editor_font_family(&self) -> SharedString {
        self.editor_typography.family()
    }

    pub fn default_code_line_numbers(&self) -> bool {
        crate::block_flow::resolve_code_line_number_default(
            self.default_code_line_numbers,
            self.form_factor,
        )
    }

    pub fn set_default_code_line_numbers(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.default_code_line_numbers != Some(show) {
            self.default_code_line_numbers = Some(show);
            self.layout = None;
            self.edgeless.clear_flow_caches();
            self.images.discard_dirty_tracking();
            cx.notify();
        }
    }

    /// Load Source Serif 4 for the editor and its font picker.
    #[cfg(not(any(target_family = "wasm", target_os = "ios", target_os = "android")))]
    pub fn register_editor_serif(cx: &ui::App) {
        Self::register_editor_serif_with_families(cx, &cx.text_system().all_font_names());
    }

    /// Make Source Serif 4 available. Reuse a list of font families if the caller has one.
    #[cfg(not(any(target_family = "wasm", target_os = "ios", target_os = "android")))]
    pub fn register_editor_serif_with_families(cx: &ui::App, families: &[String]) -> bool {
        use std::borrow::Cow;

        const UPRIGHT: &[u8] = include_bytes!(
            "../../../../packages/frontend/component/src/fonts/source-serif-4/SourceSerif4-VariableFont_opsz,wght.ttf"
        );
        const ITALIC: &[u8] = include_bytes!(
            "../../../../packages/frontend/component/src/fonts/source-serif-4/SourceSerif4-Italic-VariableFont_opsz,wght.ttf"
        );

        let family = EditorFontStyle::Serif.family();
        if families.iter().any(|name| name == family) {
            return true;
        }
        if let Err(error) = cx
            .text_system()
            .add_fonts(vec![Cow::Borrowed(UPRIGHT), Cow::Borrowed(ITALIC)])
        {
            eprintln!("Could not register {family}: {error:#}");
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use ui::{AppContext, EntityInputHandler, MouseButton, MouseDownEvent};

    use super::*;
    use crate::{
        DocState, HOME_PAGE_ID, PlaygroundTheme,
        block_flow::{FlowRect, paragraph_spec},
        editor_session::DocPoint,
    };

    fn font_sample() -> DocState {
        let mut state = DocState::new("font-sample", 43).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Editor typography", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        for (id, parent, block) in [
            (
                "root",
                None,
                BlockSpec::Page {
                    title: "Editor typography".into(),
                },
            ),
            ("note", Some("root"), BlockSpec::Note { xywh: None }),
            (
                "heading",
                Some("note"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::H2,
                    text: "Morning notes and field observations".into(),
                },
            ),
            (
                "p",
                Some("note"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Gather the river stones 🪨 and bring the field notebook. ".repeat(4),
                },
            ),
            (
                "table",
                Some("note"),
                BlockSpec::Table {
                    rows: vec![
                        vec![
                            "Field notes".into(),
                            "Varied letters, wide and narrow".into(),
                        ],
                        vec!["Distances".into(), "Approx. 12 km".into()],
                    ],
                },
            ),
        ] {
            page.add_block(id, block, parent, None, 2).unwrap();
        }
        state
    }

    fn headless_page() -> (
        ui::ApplicationHandle,
        ui::WindowHandle<PlaygroundView>,
        ui::HeadlessWindow,
    ) {
        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let window = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::new(cx);
                        view.set_document(font_sample(), cx);
                        view
                    })
                })
            })
            .unwrap();
        let headless = platform.windows().into_iter().next().unwrap();
        (app, window, headless)
    }

    #[test]
    fn page_font_metrics_drive_wrapping_pointer_hits_and_utf16_input_bounds() {
        let (app, win, hw) = headless_page();
        let mut lines = Vec::new();
        let mut caret_y = Vec::new();
        let baseline = paragraph_spec(ParagraphType::Text).line_height;
        for (size, outside_range) in [(12.0, 0.0), (24.0, 100.0)] {
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    view.set_editor_font_size(outside_range, cx);
                    assert_eq!(view.editor_font_size(), size);
                    view.set_editor_font_size(size, cx);
                })
            })
            .unwrap();
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    let revision = view.doc_rev;
                    let layout = view.flow_layout().unwrap();
                    let block = layout.block("p").unwrap();
                    let text = &block.body.text.as_ref().unwrap().layout;
                    lines.push(text.line_count());
                    assert_eq!(
                        text.line_height(),
                        baseline * size / crate::EDITOR_FONT_SIZE_DEFAULT
                    );
                    let offset = "Gather the river stones 🪨 and bring the field notebook. Gather the river stones 🪨 and"
                        .encode_utf16()
                        .count();
                    let caret = block
                        .caret_rect(DocPoint::new("p", offset as u64).caret)
                        .unwrap();
                    caret_y.push(caret.y - block.y);
                    let screen = view.screen_rect(caret, window);
                    let click = screen.center();
                    view.editor_mouse_down_with_keyboard(
                        &MouseDownEvent {
                            button: MouseButton::Left,
                            position: click,
                            click_count: 1,
                            ..Default::default()
                        },
                        window,
                        false,
                        cx,
                    );
                    assert_eq!(
                        view.document_selection().unwrap().focus.offset(),
                        offset as u64
                    );
                    assert_eq!(
                        view.character_index_for_point(click, window, cx),
                        Some(offset)
                    );
                    assert_eq!(
                        view.bounds_for_range(offset..offset, screen, window, cx),
                        Some(screen)
                    );

                    view.focus_table_cell(
                        "table".into(),
                        "row-0".into(),
                        "col-0".into(),
                        None,
                        window,
                        cx,
                    );
                    let actual = view.bounds_for_range(3..3, screen, window, cx).unwrap();
                    assert_eq!(
                        view.character_index_for_point(actual.center(), window, cx),
                        Some(3)
                    );
                    let table = view.flow_layout().unwrap();
                    let cell = &table.block("table").unwrap().body.table_cells[0];
                    let (x, line) = cell.text.caret(3);
                    let table = table.block("table").unwrap();
                    let expected = view.screen_rect(
                        FlowRect::new(
                            table.x + cell.text_origin.0 + x,
                            table.y + cell.text_origin.1 + line as f32 * cell.text.line_height(),
                            1.5,
                            cell.text.line_height(),
                        ),
                        window,
                    );
                    assert_eq!(actual, expected);
                    view.finish_inline_targets(
                        crate::overlays::InlineTargetEnd::DiscardPreedit,
                        Some(window),
                        Some(cx),
                    );

                    view.set_editor_font_size(size, cx);
                    assert!(view.layout.is_some());
                    let cached = view.flow_layout().unwrap();
                    view.set_editor_font_size(size, cx);
                    assert!(Rc::ptr_eq(&view.flow_layout().unwrap(), &cached));
                    assert_eq!(view.doc_rev, revision);
                })
            })
            .unwrap();
        }
        assert!(lines[1] > lines[0], "{lines:?}");
        assert!(caret_y[1] > caret_y[0], "{caret_y:?}");
    }

    #[test]
    fn page_font_style_is_local_idempotent_and_changes_equal_size_pixels() {
        let (app, win, hw) = headless_page();
        let dir = std::env::var_os("EDITOR_FONT_EVIDENCE_DIR").map(std::path::PathBuf::from);
        if let Some(dir) = &dir {
            std::fs::create_dir_all(dir).unwrap();
        }
        let revision = app
            .update(|cx| win.update(cx, |view, _, _| view.doc_rev))
            .unwrap();
        let mut equal_size_images = Vec::new();
        for (style, size) in [
            (EditorFontStyle::Sans, 16.0),
            (EditorFontStyle::Serif, 20.0),
            (EditorFontStyle::Mono, 14.0),
        ] {
            assert_eq!(EditorFontStyle::from_key(style.as_key()), style);
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    view.set_editor_font_size(16.0, cx);
                    view.set_editor_font_style(style, cx);
                    view.set_theme(PlaygroundTheme::Light, cx);
                })
            })
            .unwrap();
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    assert_eq!(view.editor_font_style(), style);
                    let cached = view.flow_layout().unwrap();
                    view.set_editor_font_style(style, cx);
                    assert!(Rc::ptr_eq(&view.flow_layout().unwrap(), &cached));
                    assert_eq!(view.doc_rev, revision);
                    equal_size_images.push(window.render_to_image().unwrap().into_raw());
                })
            })
            .unwrap();
            if let Some(dir) = &dir {
                for (theme, name) in [
                    (PlaygroundTheme::Light, "light"),
                    (PlaygroundTheme::Dark, "dark"),
                ] {
                    app.update(|cx| {
                        win.update(cx, |view, _, cx| {
                            view.set_theme(theme, cx);
                            view.set_editor_font_size(size, cx);
                        })
                    })
                    .unwrap();
                    hw.request_frame();
                    let image = app
                        .update(|cx| win.update(cx, |_, window, _| window.render_to_image()))
                        .unwrap()
                        .unwrap();
                    assert_eq!(image.dimensions(), (1280, 800));
                    image
                        .save(dir.join(format!("font-{}-{size}-{name}.png", style.as_key())))
                        .unwrap();
                }
            }
        }
        for (i, a) in equal_size_images.iter().enumerate() {
            assert!(equal_size_images[i + 1..].iter().all(|b| a != b));
        }
    }

    #[test]
    fn changing_the_custom_font_reflows_page_and_edgeless_notes_without_editing_them() {
        let (app, window, headless) = headless_page();
        let revision = app
            .update(|cx| window.read_with(cx, |view, _| view.doc_rev))
            .unwrap();
        for mode in [crate::PlaygroundMode::Page, crate::PlaygroundMode::Edgeless] {
            let mut widths = Vec::new();
            for family in [
                EditorFontStyle::Sans.family(),
                EditorFontStyle::Mono.family(),
            ] {
                app.update(|cx| {
                    window.update(cx, |view, window, cx| {
                        view.set_mode(mode, window, cx);
                        view.set_editor_typography(
                            EditorTypography::new(EditorFontStyle::Custom, 16.0)
                                .with_custom_family(Some(family.into())),
                            cx,
                        );
                    })
                })
                .unwrap();
                headless.request_frame();
                widths.push(
                    app.update(|cx| {
                        window.read_with(cx, |view, _| {
                            assert_eq!(view.doc_rev, revision);
                            let layout = match mode {
                                crate::PlaygroundMode::Page => view.flow_layout(),
                                crate::PlaygroundMode::Edgeless => {
                                    view.edgeless.cached_note_layout("note")
                                }
                            };
                            layout
                                .unwrap()
                                .block("p")
                                .unwrap()
                                .body
                                .text
                                .as_ref()
                                .unwrap()
                                .layout
                                .content_width()
                        })
                    })
                    .unwrap(),
                );
            }
            assert_ne!(widths[0], widths[1], "{mode:?}");
        }
    }

    #[test]
    fn edgeless_note_code_line_numbers_follow_default_setting_toggle() {
        let mut state = DocState::new("edgeless-code-ln", 47).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Edgeless code", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        for (id, parent, block) in [
            (
                "root",
                None,
                BlockSpec::Page {
                    title: "Edgeless code".into(),
                },
            ),
            (
                "note",
                Some("root"),
                BlockSpec::Note {
                    xywh: Some("[0,0,450,240]".into()),
                },
            ),
            (
                "code-note",
                Some("note"),
                BlockSpec::Code {
                    language: Some("rust".into()),
                    text: "fn main() {}".into(),
                    caption: String::new(),
                },
            ),
        ] {
            page.add_block(id, block, parent, None, 2).unwrap();
        }
        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |window, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::new(cx);
                        view.set_document(state, cx);
                        view.set_mode(crate::PlaygroundMode::Edgeless, window, cx);
                        view.set_default_code_line_numbers(true, cx);
                        view
                    })
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();

        let code_text_x = |cx: &mut ui::App| {
            win.read_with(cx, |view, _| {
                view.edgeless
                    .cached_note_layout("note")
                    .as_ref()
                    .and_then(|layout| layout.block("code-note"))
                    .and_then(|b| b.body.text.as_ref().map(|t| t.x))
                    .expect("edgeless note code layout")
            })
        };
        let x_with_numbers = app.update(code_text_x).unwrap();

        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.set_default_code_line_numbers(false, cx);
            })
        })
        .unwrap();
        hw.request_frame();
        let x_without_numbers = app.update(code_text_x).unwrap();

        assert!(
            (x_with_numbers - x_without_numbers - blocksuite_editor::block_flow::CODE_GUTTER).abs()
                < 0.5,
            "edgeless note code block must hide line numbers when default disabled ({x_with_numbers} -> {x_without_numbers})"
        );
    }
}
