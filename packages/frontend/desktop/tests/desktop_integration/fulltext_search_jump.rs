use std::{cell::RefCell, rc::Rc, time::Duration};

use affine_client::search::{BlockSearchHit, SnippetPart, searchable_blocks};
use affine_desktop::{
    DesktopAppState, DesktopShellView,
    quick_search::{BlockSearch, QuickSearchItem},
    register_desktop_fonts,
};
use affine_store::directory::DocMode;
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform,
    HeadlessWindow, Keystroke, PlatformInputHandler, PlatformWindow, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

struct SearchShell {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
    platform: Rc<HeadlessPlatform>,
}

impl SearchShell {
    fn open(state: DesktopAppState) -> Self {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .expect("desktop window")
        });
        let window = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        let shell = Self {
            app,
            handle,
            window,
            platform,
        };
        shell.frame();
        shell
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn advance(&self, ms: u64) {
        self.platform.advance_clock(Duration::from_millis(ms));
        self.platform.run_until_parked();
        self.frame();
    }

    fn shell<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut ui::Window, &mut ui::Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop view"))
    }

    fn click(&self, id: &str) {
        let pos = self.shell(|_, window, _| {
            let b = window.frame_snapshot().elements[id].bounds;
            point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
        });
        self.window.simulate_click(pos);
        self.frame();
    }

    fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
                })
                .expect("desktop window");
        });
        self.frame();
    }

    fn type_query(&self, query: &str) {
        let mut window = self.window.clone();
        let mut handler: PlatformInputHandler =
            window.take_input_handler().expect("search input handler");
        let current = handler
            .selected_text_range(false)
            .map_or(0, |sel| sel.range.end);
        handler.replace_text_in_range(Some(0..current), query);
        window.set_input_handler(handler);
        self.frame();
    }

    fn crop_snapshot_row(&self, id: &str) -> Vec<u8> {
        let (bounds, image) = self.shell(|_, window, _| {
            let bounds = window.frame_snapshot().elements[id].bounds;
            let image = window.render_to_image().expect("render frame");
            (bounds, image)
        });
        let x0 = bounds.x.max(0.0) as u32;
        let y0 = bounds.y.max(0.0) as u32;
        let x1 = (bounds.x + bounds.width).ceil().min(image.width() as f32) as u32;
        let y1 = (bounds.y + bounds.height).ceil().min(image.height() as f32) as u32;
        let mut pixels = Vec::with_capacity(((x1 - x0) * (y1 - y0) * 4) as usize);
        for y in y0..y1 {
            for x in x0..x1 {
                pixels.extend_from_slice(&image.get_pixel(x, y).0);
            }
        }
        pixels
    }
}

fn memory_block_search(
    blocks: Rc<Vec<(String, String, String)>>,
    calls: Rc<RefCell<Vec<(String, String)>>>,
    override_block_id: Option<String>,
    highlight: bool,
) -> BlockSearch {
    Rc::new(move |workspace, query| {
        calls
            .borrow_mut()
            .push((workspace.to_owned(), query.clone()));
        let needle = query.to_lowercase();
        let hits = blocks
            .iter()
            .filter_map(|(doc_id, block_id, text)| {
                let lower = text.to_lowercase();
                let pos = lower.find(&needle)?;
                let end = pos + needle.len();
                let snippet = if highlight {
                    vec![
                        SnippetPart {
                            text: text[..pos].to_owned(),
                            matched: false,
                        },
                        SnippetPart {
                            text: text[pos..end].to_owned(),
                            matched: true,
                        },
                        SnippetPart {
                            text: text[end..].to_owned(),
                            matched: false,
                        },
                    ]
                } else {
                    vec![SnippetPart {
                        text: text.clone(),
                        matched: false,
                    }]
                };
                Some(BlockSearchHit {
                    doc_id: doc_id.clone(),
                    block_id: override_block_id
                        .clone()
                        .unwrap_or_else(|| block_id.clone()),
                    snippet,
                })
            })
            .collect();
        Box::pin(async move { Ok(hits) })
    })
}

#[test]
fn quick_search_block_callback_debounces_renders_highlights_and_jumps_to_block() {
    for (click, stale) in [(true, false), (false, false), (false, true)] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.open_doc_in_active_pane("doc-sync");
        let doc_id = state
            .store
            .create_doc("Observatory notes", DocMode::Page, None, 10);
        for index in 0..28 {
            let text = format!("Observation {}: Record sky conditions.", index + 1);
            state
                .store
                .append_paragraph(&doc_id, &text, 11 + index)
                .unwrap();
        }
        let target_block = state
            .store
            .append_paragraph(&doc_id, "Observe the violet quasar tonight.", 39)
            .unwrap();
        state
            .store
            .append_paragraph(&doc_id, "Check the telescope before sunset.", 40)
            .unwrap();

        let extracted: Vec<_> =
            searchable_blocks(&state.store.get_doc(&doc_id).unwrap().try_session().unwrap())
                .unwrap()
                .into_iter()
                .map(|(block_id, text)| (doc_id.clone(), block_id, text))
                .collect();
        assert_eq!(extracted.len(), 30);

        let blocks = Rc::new(extracted);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let expected_workspace = state.store.active_workspace().id.clone();
        let override_block = stale.then(|| "removed-block".to_owned());
        state
            .quick_search
            .set_block_search_source(Some(memory_block_search(
                blocks.clone(),
                calls.clone(),
                override_block.clone(),
                true,
            )));

        let shell = SearchShell::open(state);
        shell.click("desktop.sidebar.quick_search");

        // Typing a new query before the 100 ms debounce elapses cancels the earlier query.
        shell.type_query("telescope");
        shell.advance(50);
        assert!(calls.borrow().is_empty());

        shell.type_query("quasar");
        shell.advance(100);
        assert_eq!(
            *calls.borrow(),
            vec![(expected_workspace.clone(), "quasar".to_owned())]
        );

        let block_id = if stale {
            "removed-block"
        } else {
            &target_block
        };
        let row_id = format!("desktop.qs.block.{doc_id}.{block_id}");
        shell.shell(|view, window, _| {
            assert!(
                window.frame_snapshot().elements.contains_key(&row_id),
                "expected block search row {row_id}"
            );
            assert!(view.state.quick_search.items(&view.state.store).iter().any(
                |item| matches!(
                    item,
                    QuickSearchItem::Block { hit, .. }
                        if hit.doc_id == doc_id
                            && hit.block_id == block_id
                            && hit.snippet.iter().any(|part| part.matched && part.text == "quasar")
                )
            ));
        });

        // Verify matched SnippetPart styling actually paints differently from plain text.
        if click {
            let highlighted_pixels = shell.crop_snapshot_row(&row_id);
            shell.shell(|view, _, _| {
                view.state
                    .quick_search
                    .set_block_search_source(Some(memory_block_search(
                        blocks.clone(),
                        calls.clone(),
                        override_block.clone(),
                        false,
                    )));
            });
            shell.type_query("quasa");
            shell.type_query("quasar");
            shell.advance(100);
            let unhighlighted_pixels = shell.crop_snapshot_row(&row_id);
            assert_ne!(
                highlighted_pixels, unhighlighted_pixels,
                "matched snippet part must visibly change rendered row pixels"
            );
        }

        if click {
            shell.click(&row_id);
        } else {
            shell.key("enter");
        }
        shell.frame();

        shell.shell(|view, _, cx| {
            let pane = view.state.split.active();
            assert_eq!(pane.active_route().doc_id(), Some(doc_id.as_str()));
            assert!(!view.state.quick_search.open);
            let editor = view.editor_host().pane_entity(pane.id).unwrap();
            let editor = editor.read(cx);
            if stale {
                assert!(editor.block_selection().is_empty());
            } else {
                assert_eq!(editor.block_selection(), [target_block.as_str()]);
                assert!(editor.scroll_offset() > 0.0);
            }
        });
    }
}
