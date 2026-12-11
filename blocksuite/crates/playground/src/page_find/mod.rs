mod replace;

use std::rc::Rc;

use blocksuite_editor::{
    block_flow::{FlowLayout, PageViewport},
    overlays::{EaseOut, FindBarAction, FindBarInput, FindBarLayout, find_bar},
    page_find::{FindOptions, FindUpdate, PageFind},
};
use ui::{AnyElement, AppContext, Context, Entity, KeyDownEvent, Window};

use crate::{PlaygroundMode, PlaygroundView, theme::Palette};

pub(crate) struct OpenPageFind {
    pub(crate) input: Entity<FindBarInput>,
    pub(crate) replacement: Option<Entity<FindBarInput>>,
    report: Option<replace::ReplaceReport>,
    matches: PageFind,
    pub(crate) canvas: crate::edgeless_find::CanvasFind,
    pub(crate) match_case: bool,
    whole_word: bool,
    scroll: Option<EaseOut>,
}

impl PlaygroundView {
    pub(crate) fn page_find_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.has_non_text_modal_open()
            || (self.mode == PlaygroundMode::Edgeless
                && self.edgeless.authoring.tool == crate::edgeless::EdgelessTool::Present)
        {
            return false;
        }
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        let find_key = stroke.key.eq_ignore_ascii_case("f");
        let open_find = find_key
            && modifiers.number_of_modifiers() == 1
            && (modifiers.platform || modifiers.control);
        let open_replace = self.mode == PlaygroundMode::Page
            && !self.page_readonly
            && modifiers.secondary(cx)
            && ((find_key
                && modifiers.platform
                && modifiers.alt
                && modifiers.number_of_modifiers() == 2)
                || (stroke.key.eq_ignore_ascii_case("h")
                    && modifiers.control
                    && modifiers.number_of_modifiers() == 1));
        if !open_find && !open_replace {
            return false;
        }
        let selection = self
            .editor_input_is_focused(window)
            .then(|| self.clipboard_slice())
            .flatten()
            .map(|slice| slice.plain().replace(['\r', '\n'], " "))
            .filter(|query| !query.is_empty());
        if let Some(find) = &self.page_find {
            let focus = find.input.update(cx, |input, cx| {
                input.select_query(selection, cx);
                input.focus.clone()
            });
            focus.focus(window, cx);
            window.notify_text_input_changed(&focus);
            window.notify_text_selection_changed(&focus);
        } else {
            let input = cx.new(|cx| FindBarInput::new(selection.unwrap_or_default(), window, cx));
            cx.observe(&input, |_, _, cx| cx.notify()).detach();
            input.read(cx).focus.clone().focus(window, cx);
            self.page_find = Some(Box::new(OpenPageFind {
                input,
                replacement: None,
                report: None,
                matches: PageFind::default(),
                canvas: Default::default(),
                match_case: false,
                whole_word: false,
                scroll: None,
            }));
        }
        if open_replace {
            self.open_page_replace(window, cx);
        } else if let Some(find) = &mut self.page_find {
            find.replacement = None;
            find.report = None;
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
        true
    }

    pub(crate) fn close_page_find(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.page_find.take().is_none() {
            return false;
        }
        self.editor_focus.focus(window, cx);
        cx.notify();
        true
    }

    pub(crate) fn cancel_find_composition(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.page_find.as_ref().is_some_and(|find| {
            find.focused_field(window, cx)
                .is_some_and(|field| field.update(cx, FindBarInput::cancel_composition))
        })
    }

    pub(crate) fn dismiss_page_find(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if let Some(find) = self.page_find.take()
            && let Some(window) = window
            && find.focused_field(window, cx).is_some()
        {
            self.editor_focus.focus(window, cx);
        }
    }

    pub(crate) fn cancel_find_scroll(&mut self) {
        if let Some(find) = &mut self.page_find {
            find.scroll = None;
        }
    }

    fn page_find_action(
        &mut self,
        action: FindBarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mode == PlaygroundMode::Edgeless && !matches!(action, FindBarAction::Close) {
            self.edgeless_find_action(action, window, cx);
            return;
        }
        match action {
            FindBarAction::Close => {
                self.close_page_find(window, cx);
                return;
            }
            FindBarAction::ToggleReplace => {
                self.toggle_page_replace(window, cx);
                return;
            }
            FindBarAction::Replace | FindBarAction::ReplaceAll if self.page_readonly => return,
            _ => {}
        }
        let width = self
            .current_page_geometry(f32::from(self.canvas_rect(window).1.width))
            .column_width;
        let Some(layout) = self.ensure_layout(width, window) else {
            return;
        };
        let (Some(snapshot), Some(find)) = (self.snapshot.as_deref(), self.page_find.as_mut())
        else {
            return;
        };
        match action {
            FindBarAction::ToggleCase => {
                find.match_case = !find.match_case;
                find.report = None;
            }
            FindBarAction::ToggleWholeWord => {
                find.whole_word = !find.whole_word;
                find.report = None;
            }
            _ => {}
        }
        find.matches.sync_with_document(
            snapshot,
            self.doc_rev,
            &layout,
            find.input.read(cx).query(),
            FindOptions {
                match_case: find.match_case,
                whole_word: find.whole_word,
            },
            self.page_id
                .as_deref()
                .and_then(|id| self.state.workspace.page(id)),
        );
        match action {
            FindBarAction::Previous => find.matches.step(true),
            FindBarAction::Next => find.matches.step(false),
            FindBarAction::Replace | FindBarAction::ReplaceAll => {
                self.replace_page_find_match(
                    &layout,
                    matches!(action, FindBarAction::ReplaceAll),
                    window,
                    cx,
                );
                return;
            }
            _ => {}
        }
        if matches!(action, FindBarAction::Previous | FindBarAction::Next) {
            find.matches.track_active(
                self.page_id
                    .as_deref()
                    .and_then(|id| self.state.workspace.page(id)),
            );
        }
        self.reveal_find_match(&layout, window, cx);
        cx.notify();
    }

    pub(crate) fn prepare_page_find(
        &mut self,
        layout: &Rc<FlowLayout>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page_readonly
            && let Some(find) = &mut self.page_find
            && let Some(replacement) = find.replacement.take()
        {
            if replacement.read(cx).focus.is_focused(window) {
                find.input.read(cx).focus.clone().focus(window, cx);
            }
            find.report = None;
        }
        let (Some(snapshot), Some(find)) = (self.snapshot.as_deref(), self.page_find.as_mut())
        else {
            return;
        };
        match find.matches.sync_with_document(
            snapshot,
            self.doc_rev,
            layout,
            find.input.read(cx).query(),
            FindOptions {
                match_case: find.match_case,
                whole_word: find.whole_word,
            },
            self.page_id
                .as_deref()
                .and_then(|id| self.state.workspace.page(id)),
        ) {
            FindUpdate::Query => {
                if !find
                    .report
                    .as_ref()
                    .is_some_and(|report| report.query == find.input.read(cx).query())
                {
                    find.report = None;
                }
                self.reveal_find_match(layout, window, cx);
            }
            FindUpdate::Layout => find.scroll = None,
            FindUpdate::Replacement => self.reveal_find_match(layout, window, cx),
            FindUpdate::Unchanged => {}
        }
        let now = self.now_ms(cx);
        if let Some(find) = &mut self.page_find
            && let Some(motion) = find.scroll
        {
            self.scroll_y = motion.value_at(now) as f32;
            if motion.is_finished(now) {
                find.scroll = None;
            } else {
                window.request_animation_frame();
            }
        }
    }

    fn reveal_find_match(&mut self, layout: &FlowLayout, window: &mut Window, cx: &Context<Self>) {
        let now = self.now_ms(cx);
        let top = self.find_top();
        let viewport =
            (self.window_size.1 - self.topbar_height() - self.ime_insets.last_bottom).max(40.0);
        let Some(find) = self.page_find.as_mut() else {
            return;
        };
        let Some((block, rect, cell)) = find.matches.active_rect(layout) else {
            find.scroll = None;
            return;
        };
        let height = if !self.page_readonly && find.replacement.is_some() {
            110.0
        } else {
            56.0
        };
        let upper = (top + height).min(viewport * 0.5);
        let target = if rect.y < self.scroll_y + upper {
            rect.y - upper
        } else if rect.bottom() > self.scroll_y + viewport - 16.0 {
            rect.bottom() - viewport + 16.0
        } else {
            self.scroll_y
        }
        .clamp(0.0, self.max_scroll);
        if let Some(code) = block.body.code_scroll {
            let x = rect.right() - block.x - code.area.x;
            if let Some(cell) = cell {
                self.overlays.reveal_table_cell_x(
                    &block.block_id,
                    cell.x - code.area.x,
                    cell.right() - code.area.x,
                    x,
                    code,
                );
            } else {
                self.overlays.reveal_code_x(&block.block_id, x, code);
            }
        }
        self.page_scroll_fling = None;
        self.editor.reveal = false;
        self.reading_anchor = None;
        if cx.reduce_motion() {
            self.scroll_y = target;
            find.scroll = None;
        } else {
            find.scroll = ((target - self.scroll_y).abs() > 0.5).then(|| {
                EaseOut::with_duration(f64::from(self.scroll_y), f64::from(target), now, 170.0)
            });
        }
        if find.scroll.is_some() {
            window.request_animation_frame();
        }
    }

    pub(crate) fn page_find_highlights(
        &self,
        layout: &FlowLayout,
        viewport: PageViewport,
        paint: &crate::block_flow::PagePaint,
        palette: &Palette,
    ) -> Vec<AnyElement> {
        self.page_find.as_ref().map_or_else(Vec::new, |find| {
            find.matches.highlights(layout, viewport, paint, palette)
        })
    }

    pub(crate) fn page_find_has_focus(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.page_find
            .as_ref()
            .is_some_and(|find| find.focused_field(window, cx).is_some())
    }

    fn find_top(&self) -> f32 {
        if self.hide_chrome {
            8.0
        } else {
            (80.0 - self.topbar_height()).max(8.0)
        }
    }

    pub(crate) fn render_page_find(
        &self,
        viewport_width: f32,
        palette: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let find = self.page_find.as_ref()?;
        let canvas = self.mode == PlaygroundMode::Edgeless;
        let can_replace = !canvas && !self.page_readonly;
        let right = if viewport_width >= 460.0 { 28.0 } else { 8.0 };
        let dispatch = cx.listener(|this, action: &FindBarAction, window, cx| {
            this.page_find_action(*action, window, cx);
        });
        Some(find_bar(
            find.input.clone(),
            can_replace.then(|| find.replacement.clone()).flatten(),
            FindBarLayout {
                can_replace,
                status: find
                    .report
                    .as_ref()
                    .map_or_else(String::new, |report| report.label(self.locale)),
                count: if canvas {
                    find.canvas.matches.count()
                } else {
                    find.matches.count()
                },
                match_case: find.match_case,
                whole_word: if canvas {
                    find.canvas.whole_word
                } else {
                    find.whole_word
                },
                edgeless: canvas,
                width: (viewport_width - right - 8.0).clamp(0.0, 400.0),
                right,
                top: self.find_top(),
                locale: self.locale,
            },
            palette,
            move |action, window, cx| dispatch(&action, window, cx),
            window,
            cx,
        ))
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod tests_whole_word;
