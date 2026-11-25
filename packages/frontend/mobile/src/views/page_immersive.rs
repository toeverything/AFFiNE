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
        let Some(editor) = self.page_editor.entity() else {
            return;
        };
        let editor = editor.read(cx);
        if editor.active_page_id() != Some(doc_id.as_str()) {
            return;
        }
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
        measure_page_content(&mut self.published_a11y_tree, editor, window, clip);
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
