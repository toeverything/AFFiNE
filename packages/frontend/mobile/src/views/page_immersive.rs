//! The page chrome of the shell: the immersive chrome of a landscape Edgeless page
//! (`0.27.5` `mobile-detail-page.immersive.ts`), the header actions that run host requests, and
//! the embedded editor of the `Page` route.
//!
//! A tap on the canvas shows or hides the header and the tab bar, and shown chrome hides again
//! after [`IMMERSIVE_CHROME_HIDE_MS`]. The toolbars of the canvas stop their presses, so a press
//! that reaches the editor host is a press on the canvas.

use std::time::Duration;

use ui::{Context, InteractiveElement, MouseButton, Window, px};

use crate::{
    a11y::measure_page_content,
    state::{IMMERSIVE_CHROME_HIDE_MS, ImmersiveTap, MobileRoute, MobileSheet},
};

use super::{A11yBoundsMap, MobileShellView, NativeSelectionUi};

/// Accessibility ID of the `Share` button of the page header.
pub(crate) const PAGE_SHARE_ID: &str = "mobile.page.share_btn";
/// Accessibility ID of the action that shows the hidden chrome of an immersive page.
pub(crate) const PAGE_SHOW_CHROME_ID: &str = "mobile.page.show_chrome";

/// Whether the shown page is immersive and whether it hides its chrome, from the full window
/// size. The header, the tab bar, the canvas taps, and the accessibility tree all read it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct PageChrome {
    pub(crate) immersive: bool,
    pub(crate) hidden: bool,
}

impl MobileShellView {
    pub fn page_editor(&self) -> Option<&ui::Entity<playground::PlaygroundView>> {
        self.page_editor.entity()
    }

    /// Let the native host draw the selection UI of the embedded editor (see
    /// [`NativeSelectionUi`]).
    pub fn set_native_selection_ui(&mut self, selection_ui: NativeSelectionUi) {
        self.page_editor.set_selection_ui(selection_ui);
    }

    pub fn ingest_media_into_active_page(
        &mut self,
        input: &affine_client::PickedMediaInput,
        block_id: &str,
        now_ms: i64,
        cx: &mut Context<Self>,
    ) -> Option<affine_client::InsertedMediaBlock> {
        let inserted =
            self.page_editor
                .ingest_media(&mut self.state, input, block_id, now_ms, cx)?;
        #[cfg(not(target_family = "wasm"))]
        self.store_imported_media(cx);
        Some(inserted)
    }

    /// Keep the immersive chrome of the shown route and resolve it for the window size.
    pub(super) fn resolve_page_chrome(&mut self, width: f32, height: f32) -> PageChrome {
        self.state.sync_immersive_chrome();
        PageChrome {
            immersive: self
                .state
                .page_doc_id()
                .is_some_and(|doc_id| self.state.page_immersive(doc_id, width, height)),
            hidden: self.state.page_chrome_hidden(width, height),
        }
    }

    /// Hide the immersive chrome that the show of `generation` made visible, once
    /// [`IMMERSIVE_CHROME_HIDE_MS`] passed on the scheduler clock.
    pub(crate) fn schedule_immersive_hide(&mut self, generation: u64, cx: &mut Context<Self>) {
        let delay = cx
            .background_executor()
            .timer(Duration::from_millis(IMMERSIVE_CHROME_HIDE_MS));
        cx.spawn(async move |view, cx| {
            delay.await;
            let _ = view.update(cx, |shell, cx| {
                if shell.state.hide_immersive_chrome(generation) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Accessibility actions of the page header that run host requests, and the action that
    /// shows the hidden chrome of an immersive page. That chrome stays until the next canvas
    /// tap, so a screen reader reaches `Back` and the tab bar.
    pub(crate) fn perform_page_chrome_a11y_action(
        &mut self,
        node_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.state.active_sheet != MobileSheet::None {
            return false;
        }
        let Some(doc_id) = self.state.page_doc_id().map(str::to_string) else {
            return false;
        };
        match node_id {
            PAGE_SHARE_ID if self.state.page_shows_share(&doc_id) => {
                self.open_share_action(&doc_id, cx);
                true
            }
            PAGE_SHOW_CHROME_ID => {
                let (width, height) = self.last_viewport;
                self.state.page_chrome_hidden(width, height)
                    && self.state.toggle_immersive_chrome().is_some()
            }
            _ => false,
        }
    }

    /// Measure the semantic content of the embedded editor of the shown page, clipped to the
    /// window above the tab bar.
    pub(super) fn measure_page_semantics(
        &mut self,
        measured: &A11yBoundsMap,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let MobileRoute::Page(doc_id) = &self.state.route else {
            return;
        };
        let editor = self
            .page_editor
            .entity()
            .map(|editor| editor.read(cx))
            .filter(|editor| editor.active_page_id() == Some(doc_id.as_str()))
            .map(|editor| {
                let viewport = window.visual_viewport_bounds();
                let top = editor.canvas_origin().y.max(viewport.origin.y);
                let bottom = measured
                    .borrow()
                    .get("mobile.tab.home")
                    .map_or(viewport.bottom(), |tab| px(tab.y).min(viewport.bottom()));
                let clip = ui::Bounds::new(
                    ui::point(viewport.origin.x, top),
                    ui::size(viewport.size.width, (bottom - top).max(px(0.0))),
                );
                (editor, window, clip)
            });
        measure_page_content(&mut self.published_a11y_tree, &self.state, doc_id, editor);
    }
}

/// Listen for canvas taps on the editor host of an immersive page.
pub(super) fn immersive_canvas_taps(
    host: ui::Stateful<ui::Div>,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    host.on_mouse_down(
        MouseButton::Left,
        cx.listener(|this, event: &ui::MouseDownEvent, _, _| {
            this.state
                .press_immersive_canvas(event.position.x.into(), event.position.y.into());
        }),
    )
    .on_mouse_up(
        MouseButton::Left,
        cx.listener(|this, event: &ui::MouseUpEvent, _, cx| {
            let selection = this
                .page_editor()
                .is_some_and(|editor| !editor.read(cx).edgeless_selection().is_empty());
            let (x, y) = (event.position.x.into(), event.position.y.into());
            match this.state.release_immersive_canvas(x, y, selection) {
                ImmersiveTap::Ignored => {}
                ImmersiveTap::Shown(generation) => {
                    this.schedule_immersive_hide(generation, cx);
                    cx.notify();
                }
                ImmersiveTap::Hidden => cx.notify(),
            }
        }),
    )
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use affine_client::AccessibilityTree;
    use ui::{
        Application, Bounds, HeadlessPlatform, HeadlessWindow, WindowBounds, WindowHandle,
        WindowOptions, point, prelude::*, px, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{
        Locale, MobileDocBlock, MobileDocRecord, MobileRoute, MobileShellView,
        a11y::build_accessibility_tree_with_layout, seed_showcase_state, state::DocMode,
        validate_accessibility_tree,
    };

    const BLOCK: &str = "mobile.page.block.";

    struct Host {
        app: ui::ApplicationHandle,
        platform: Rc<HeadlessPlatform>,
        headless: HeadlessWindow,
        window: WindowHandle<MobileShellView>,
    }

    impl Host {
        fn open(blocks: usize, mode: DocMode) -> Self {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-10");
            state
                .active_workspace_mut()
                .docs_mut()
                .push(MobileDocRecord {
                    id: "long".into(),
                    title: "Long".into(),
                    body_preview: String::new(),
                    tags: Vec::new(),
                    updated_date_ms: Some(1),
                    updated_at_ms: 1,
                    is_favorite: false,
                    trashed: false,
                    journal_date: None,
                    primary_mode: mode,
                    clock: 1,
                    outgoing_edges: Vec::new(),
                    blocks: (0..blocks)
                        .map(|i| MobileDocBlock::Paragraph {
                            id: format!("p{i}"),
                            text: format!("Line {i}"),
                        })
                        .collect(),
                });
            state.route = MobileRoute::Page("long".into());
            let platform = HeadlessPlatform::new(390, 844, 2.0);
            let handle: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::default();
            let handle_out = handle.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::register_mobile_fonts(cx).expect("register mobile fonts");
                let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..WindowOptions::default()
                };
                let win = cx
                    .open_window(options, move |_, cx| {
                        cx.new(|cx| MobileShellView::new(state, cx))
                    })
                    .expect("open mobile window");
                *handle_out.borrow_mut() = Some(win);
            });
            let window = handle.borrow_mut().take().expect("window handle");
            let headless = platform.windows().into_iter().next().expect("window");
            let host = Self {
                app,
                platform,
                headless,
                window,
            };
            host.pump();
            host
        }

        fn pump(&self) {
            for _ in 0..2 {
                self.headless.request_frame();
                self.platform.run_until_parked();
            }
        }

        fn update<R>(
            &self,
            f: impl FnOnce(&mut MobileShellView, &mut ui::Context<MobileShellView>) -> R,
        ) -> R {
            self.app
                .update(|cx| self.window.update(cx, |view, _, cx| f(view, cx)))
                .expect("update shell")
        }

        fn tree(&self) -> AccessibilityTree {
            self.update(|view, _| view.published_a11y_tree().clone())
        }
    }

    fn main_block_ids(tree: &AccessibilityTree) -> Vec<String> {
        tree.nodes["app.main"]
            .children
            .iter()
            .filter(|id| id.starts_with(BLOCK))
            .cloned()
            .collect()
    }

    fn block_index(id: &str) -> usize {
        id.strip_prefix("mobile.page.block.p")
            .and_then(|n| n.parse().ok())
            .unwrap_or(usize::MAX)
    }

    /// The block nodes are the painted blocks only, in reading order between the title and
    /// `Back`, and every painted block has a node with height.
    fn assert_painted_blocks(tree: &AccessibilityTree, around: usize) {
        assert!(validate_accessibility_tree(tree).is_empty());
        let ids = main_block_ids(tree);
        let node_ids: Vec<&String> = tree
            .nodes
            .keys()
            .filter(|id| id.starts_with(BLOCK))
            .collect();
        assert_eq!(ids.len(), node_ids.len());
        assert!((3..40).contains(&ids.len()), "{} painted blocks", ids.len());
        assert!(
            ids.windows(2)
                .all(|w| block_index(&w[0]) < block_index(&w[1]))
        );
        assert!(ids.iter().any(|id| block_index(id) == around), "{ids:?}");
        let children = &tree.nodes["app.main"].children;
        let title = children.iter().position(|id| id == "mobile.page.title");
        assert_eq!(
            children.get(title.map_or(usize::MAX, |at| at + 1)),
            ids.first()
        );
        assert_eq!(
            children.last().map(String::as_str),
            Some("mobile.page.back_btn")
        );
        for id in &ids {
            assert!(tree.nodes[id].bounds.height > 0.0, "{id}");
        }
    }

    #[test]
    fn live_page_editor_publishes_painted_blocks_while_scrolling_and_keeps_focus() {
        let host = Host::open(1_000, DocMode::Page);
        // The frame leaves the blocks to the editor that paints them.
        let deferred = host.update(|view, cx| {
            let (width, height) = view.last_viewport;
            let safe = view.last_safe_area;
            view.sync_a11y_tree(width, height, safe);
            cx.notify();
            view.published_a11y_tree().clone()
        });
        assert!(main_block_ids(&deferred).is_empty());
        assert!(!deferred.nodes.keys().any(|id| id.starts_with(BLOCK)));
        host.pump();
        assert_painted_blocks(&host.tree(), 0);

        host.update(|view, cx| {
            let editor = view.page_editor().cloned().expect("live editor");
            assert!(editor.update(cx, |editor, cx| editor.scroll_to_block("p500", cx)));
            cx.notify();
        });
        host.pump();
        let scrolled = host.tree();
        assert_painted_blocks(&scrolled, 500);
        assert!(!scrolled.nodes.contains_key("mobile.page.block.p0"));

        host.update(|view, cx| {
            view.state.focused_a11y_id = Some("mobile.page.block.p3".into());
            cx.notify();
        });
        host.pump();
        let focused = host.tree();
        assert!(validate_accessibility_tree(&focused).is_empty());
        let kept = &focused.nodes["mobile.page.block.p3"];
        assert!(kept.focused);
        assert_eq!(kept.bounds, affine_client::AccessibilityBounds::default());
        assert!(!focused.nodes["app.main"].focused);
        let ids = main_block_ids(&focused);
        assert_eq!(
            ids.first().map(String::as_str),
            Some("mobile.page.block.p3")
        );
        assert!(ids.iter().any(|id| block_index(id) == 500));
    }

    #[test]
    fn edgeless_and_empty_pages_keep_the_frame_estimates() {
        let host = Host::open(1_000, DocMode::Edgeless);
        let tree = host.tree();
        let expected = host.update(|view, _| {
            let (width, height) = view.last_viewport;
            let safe = view.last_safe_area;
            build_accessibility_tree_with_layout(&mut view.state, width, height, safe)
        });
        assert!(validate_accessibility_tree(&tree).is_empty());
        assert_eq!(main_block_ids(&tree), main_block_ids(&expected));
        for id in main_block_ids(&tree) {
            assert_eq!(tree.nodes[&id].bounds, expected.nodes[&id].bounds, "{id}");
        }
        assert!(tree.nodes.contains_key("mobile.page.block.p0"));
        assert!(!tree.nodes.contains_key("mobile.page.block.p500"));

        let empty = Host::open(0, DocMode::Page).tree();
        assert!(validate_accessibility_tree(&empty).is_empty());
        assert_eq!(main_block_ids(&empty), ["mobile.page.block.body"]);
        assert!(empty.nodes["mobile.page.block.body"].bounds.height > 0.0);
    }
}
