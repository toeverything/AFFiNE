//! Host elements in the page column, including an optional replacement for the editable title.
//!
//! A slot takes space in the page layout. Scrolling, hit testing, the caret and the selection
//! thus use one set of world coordinates for the slots, the title and the blocks.

use std::{cell::Cell, rc::Rc};

use ui::{AnyElement, App, Context, MouseButton, Window, canvas, div, prelude::*, px};

use crate::{
    PlaygroundView,
    block_flow::{BOTTOM_PADDING, FlowLayout, FlowRect, PageViewport, title_spec},
};

type RenderSlot = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// One host element that spans the page column.
pub struct PageSlot {
    expected_height: f32,
    content: u64,
    render: RenderSlot,
}

impl PageSlot {
    /// `expected_height` is the height in the first layout. The view then uses the height that
    /// it measures. `content` identifies what `render` shows: a change makes the view measure
    /// the slot again, also while it is out of the viewport. `render` must not read the
    /// [`PlaygroundView`] that shows the slot.
    pub fn new(
        expected_height: f32,
        content: u64,
        render: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Self {
            expected_height: expected_height.ceil(),
            content,
            render: Rc::new(render),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Measured {
    expected_height: f32,
    content: u64,
    width: f32,
    height: f32,
}

#[derive(Default)]
struct SlotState {
    slot: Option<PageSlot>,
    measured: Rc<Cell<Option<Measured>>>,
}

impl SlotState {
    /// The measured height for the expected height, kept across width changes until the view
    /// measures the slot at the new width.
    fn height(&self) -> f32 {
        let Some(slot) = &self.slot else {
            return 0.0;
        };
        self.measured
            .get()
            .filter(|m| m.expected_height == slot.expected_height)
            .map_or(slot.expected_height, |m| m.height)
    }

    /// Whether no measurement exists for the slot at `width`.
    fn unmeasured(&self, slot: &PageSlot, width: f32) -> bool {
        self.measured.get().is_none_or(|m| {
            (m.expected_height, m.content, m.width) != (slot.expected_height, slot.content, width)
        })
    }
}

/// Space that the slots take in one page layout.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PageSlotHeights {
    above_title: f32,
    pub(crate) title: Option<f32>,
    below_title: f32,
    below_blocks: f32,
}

impl PageSlotHeights {
    /// Move the title and the blocks of a flow without slots down by the slot heights.
    pub(crate) fn make_room(self, layout: &mut FlowLayout) {
        if self == Self::default() || layout.height == 0.0 {
            return;
        }
        for block in &mut layout.blocks {
            block.y += self.above_title;
            if !block.is_title_block {
                block.y += self.below_title;
            }
        }
        layout.height += self.above_title + self.below_title + self.below_blocks;
        // Whole-pixel slots keep the `y` values exact; the splices check the result again.
        let whole = [self.above_title, self.below_title, self.below_blocks]
            .iter()
            .all(|v| v.is_finite() && (0.0..=8_388_608.0).contains(v) && v.fract() == 0.0);
        let exact = layout.lookup.exact_int_y() && whole;
        layout.lookup.clear_indexes();
        layout.lookup.set_exact_int_y(exact);
    }
}

#[derive(Default)]
pub(crate) struct PageSlots {
    above_title: SlotState,
    title: SlotState,
    below_title: SlotState,
    below_blocks: SlotState,
}

impl PageSlots {
    pub(crate) fn replaces_title(&self) -> bool {
        self.title.slot.is_some()
    }

    pub(crate) fn heights(&self, _width: f32) -> PageSlotHeights {
        PageSlotHeights {
            above_title: self.above_title.height(),
            title: self.replaces_title().then(|| self.title.height()),
            below_title: self.below_title.height(),
            below_blocks: self.below_blocks.height(),
        }
    }
}

impl PlaygroundView {
    /// Set the host elements of the page column for the next frame. `above_title` starts below
    /// the top padding of the page. `below_title` starts below the bottom padding of the title.
    pub fn set_page_slots(&mut self, above_title: Option<PageSlot>, below_title: Option<PageSlot>) {
        self.page_slots.above_title.slot = above_title;
        self.page_slots.below_title.slot = below_title;
    }

    /// Supply a static title in place of the editable Page title. Passing `None` restores it.
    pub fn set_page_title_slot(
        &mut self,
        title: Option<PageSlot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let starts_replacement = self.mode == crate::PlaygroundMode::Page
            && title.is_some()
            && !self.page_slots.replaces_title();
        if starts_replacement
            && let Some(root) = self.snapshot.as_ref().and_then(|snap| snap.root.as_ref())
        {
            if self.block_selection_return_caret.as_ref() == Some(&root.id) {
                self.block_selection_return_caret = None;
            }
            if self
                .editor
                .selection
                .as_ref()
                .is_some_and(|sel| sel.anchor.block_id == root.id || sel.focus.block_id == root.id)
            {
                self.commit_active_preedit(window, cx);
            }
        }
        self.page_slots.title.slot = title;
        if starts_replacement {
            self.prune_dangling_selection(Some(window), cx);
        }
    }

    /// Set the host element placed below the page body blocks above the bottom padding.
    pub fn set_page_footer_slot(&mut self, below_blocks: Option<PageSlot>) {
        self.page_slots.below_blocks.slot = below_blocks;
    }

    pub(crate) fn page_slot_elements(
        &self,
        layout: &FlowLayout,
        viewport: PageViewport,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let heights = self.page_slots.heights(layout.width);
        let viewport_width = f32::from(window.viewport_size().width);
        let spec = title_spec(self.form_factor, viewport_width);
        let (title_y, title_height, title_bottom) = if let Some(height) = heights.title
            && layout.height > 0.0
        {
            (
                spec.margin_top + heights.above_title,
                height,
                spec.margin_bottom,
            )
        } else if let Some(title) = layout.blocks.first().filter(|block| block.is_title_block) {
            (title.y, title.body.height, title.body.margin_bottom)
        } else {
            return Vec::new();
        };
        let below_title_y = title_y + title_height + title_bottom;
        let below_blocks_y = (layout.height - BOTTOM_PADDING - heights.below_blocks)
            .max(below_title_y + heights.below_title);
        [
            (
                &self.page_slots.above_title,
                title_y - heights.above_title,
                heights.above_title,
            ),
            (&self.page_slots.title, title_y, title_height),
            (
                &self.page_slots.below_title,
                below_title_y,
                heights.below_title,
            ),
            (
                &self.page_slots.below_blocks,
                below_blocks_y,
                heights.below_blocks,
            ),
        ]
        .into_iter()
        .filter_map(|(state, y, height)| {
            let slot = state.slot.as_ref()?;
            let rect = FlowRect::new(0.0, y, layout.width, height);
            // A slot out of the viewport still lays out once for a new measurement, so that the
            // blocks below it move when it changes.
            if !viewport.intersects(&rect) && !state.unmeasured(slot, layout.width) {
                return None;
            }
            let content = (slot.render)(window, cx);
            let measured = state.measured.clone();
            let (expected_height, content_key) = (slot.expected_height, slot.content);
            let view = cx.weak_entity();
            let probe = canvas(
                move |bounds, window, app| {
                    let next = Measured {
                        expected_height,
                        content: content_key,
                        width: rect.w,
                        height: f32::from(bounds.size.height).ceil(),
                    };
                    measured.set(Some(next));
                    if next.height != rect.h {
                        window.defer(app, move |_, app| {
                            let _ = view.update(app, |_, cx| cx.notify());
                        });
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0();
            let local = viewport.to_local(&rect);
            // Only a press stops here. The view root must see each move and release, because a
            // text or block drag can cross a slot.
            let mut element = div()
                .absolute()
                .left(px(local.x))
                .top(px(local.y))
                .w(px(local.w))
                .flex()
                .flex_col()
                .cursor_default();
            for button in [MouseButton::Left, MouseButton::Right] {
                element = element.on_mouse_down(
                    button,
                    cx.listener(|this, _, _, cx| {
                        let now_ms = this.now_ms(cx);
                        this.overlays.pointer_pressed(now_ms);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                );
            }
            Some(element.child(content).child(probe).into_any_element())
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_editor::block_flow::TITLE_PADDING_Y;
    use std::cell::Cell;

    use super::*;

    struct Harness {
        app: ui::ApplicationHandle,
        platform: Rc<ui::HeadlessPlatform>,
        view: ui::WindowHandle<PlaygroundView>,
    }

    impl Harness {
        fn new() -> Self {
            let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
            let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let view = app
                .update(|cx| {
                    cx.open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(PlaygroundView::new)
                    })
                })
                .unwrap();
            Self {
                app,
                platform,
                view,
            }
        }

        fn update(&self, f: impl FnOnce(&mut PlaygroundView)) {
            let _guard = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK.lock().unwrap();
            self.app.update(|cx| {
                self.view
                    .update(cx, |view, _, cx| {
                        f(view);
                        cx.notify();
                    })
                    .unwrap();
            });
        }

        /// Draw two frames: the second one uses the measured heights. Answer the title y, the
        /// first block y, the page height, the number of blocks that the last pass laid out,
        /// and the scroll offset.
        fn frames(&self) -> (f32, f32, f32, usize, f32) {
            let _guard = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK.lock().unwrap();
            let window = self.platform.windows().into_iter().next().unwrap();
            for _ in 0..2 {
                self.platform.run_until_parked();
                window.request_frame();
            }
            self.app.update(|cx| {
                self.view
                    .update(cx, |view, _, _| {
                        let layout = view.flow_layout().unwrap();
                        (
                            layout.blocks[0].y,
                            layout.blocks[1].y,
                            layout.height,
                            layout.stats.laid_out,
                            view.scroll_y,
                        )
                    })
                    .unwrap()
            })
        }
    }

    fn fixed(expected: f32, height: f32) -> PageSlot {
        PageSlot::new(expected, 0, move |_, _| {
            div().h(px(height)).w_full().into_any_element()
        })
    }

    #[test]
    fn slots_move_the_title_and_blocks_without_a_new_block_layout() {
        let harness = Harness::new();
        let frame = |slots: Option<(f32, f32, f32)>| {
            harness.update(|view| {
                let (above, below) = slots
                    .map(|(above, expected, below)| (fixed(above, above), fixed(expected, below)))
                    .unzip();
                view.set_page_slots(above, below);
            });
            let (title, block, height, laid_out, _) = harness.frames();
            (title, block, height, laid_out)
        };
        let (title, block, height, _) = frame(None);
        assert_eq!(title, TITLE_PADDING_Y);
        for (above, expected, below) in [(36.0, 65.0, 65.0), (72.0, 100.0, 264.0)] {
            assert_eq!(
                frame(Some((above, expected, below))),
                (
                    title + above,
                    block + above + below,
                    height + above + below,
                    0
                )
            );
        }
        assert_eq!(frame(None), (title, block, height, 0));
    }

    #[test]
    fn a_slot_above_the_viewport_is_measured_again_when_its_content_changes() {
        const SCROLL: f32 = 600.0;
        let harness = Harness::new();
        let (_, block, height, _, _) = harness.frames();
        // The content grows from one line to three at the same expected height, as wrapped
        // tags do.
        let lines = Rc::new(Cell::new(1.0_f32));
        let slot = |content| {
            let lines = lines.clone();
            PageSlot::new(30.0, content, move |_, _| {
                div().h(px(30.0 * lines.get())).w_full().into_any_element()
            })
        };
        harness.update(|view| view.set_page_slots(None, Some(slot(1))));
        assert_eq!(
            harness.frames(),
            (TITLE_PADDING_Y, block + 30.0, height + 30.0, 0, 0.0)
        );
        harness.update(|view| view.scroll_y = SCROLL);
        assert_eq!(harness.frames().4, SCROLL);
        lines.set(3.0);
        harness.update(|view| view.set_page_slots(None, Some(slot(2))));
        assert_eq!(
            harness.frames(),
            (TITLE_PADDING_Y, block + 90.0, height + 90.0, 0, SCROLL)
        );
    }

    #[test]
    fn slot_keeps_measured_height_across_width_changes_until_remeasured() {
        let mut state = SlotState::default();
        let make = |expected: f32, content: u64| {
            PageSlot::new(expected, content, |_, _| div().into_any_element())
        };
        state.slot = Some(make(180.0, 1));
        assert_eq!(state.height(), 180.0);
        assert!(state.unmeasured(state.slot.as_ref().unwrap(), 700.0));

        state.measured.set(Some(Measured {
            expected_height: 180.0,
            content: 1,
            width: 700.0,
            height: 210.0,
        }));
        assert_eq!(state.height(), 210.0);
        assert!(!state.unmeasured(state.slot.as_ref().unwrap(), 700.0));

        // Width changes while dragging: keep the previous measured height so the body does not
        // jump back to `expected_height`, while still marking the new width unmeasured.
        state.slot = Some(make(180.0, 1));
        assert_eq!(state.height(), 210.0);
        assert!(state.unmeasured(state.slot.as_ref().unwrap(), 699.0));

        // A baseline change (for example collapsing the table) resets immediately.
        state.slot = Some(make(58.0, 1));
        assert_eq!(state.height(), 58.0);
    }
}
