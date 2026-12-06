//! Input handler for the shell text fields.

use std::ops::Range;

use ui::{
    Bounds, Context, EntityInputHandler, Hsla, Pixels, Point, UTF16Selection, Window, px, size,
};

use crate::state::MobileSheet;

use super::{MobileShellView, field_text};

impl EntityInputHandler for MobileShellView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let (text, range) = self.state.active_text_field()?.text_for_range(range);
        *adjusted_range = Some(range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let field = self.state.active_text_field()?;
        Some(UTF16Selection {
            range: field.selected_range(),
            reversed: *field.reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut field) = self.state.active_text_field() {
            field.select(range_utf16);
            cx.notify();
        }
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.state.active_text_field()?.len_utf16())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        if self.state.active_sheet == MobileSheet::WorkspaceDrawer {
            self.state.drawer_filter_preedit.clone()
        } else {
            self.state.search_preedit.clone()
        }
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = self.state.active_text_field() {
            *field.preedit = None;
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut field) = self.state.active_text_field() {
            field.replace(range, text);
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut field) = self.state.active_text_field() {
            field.replace_and_mark(range, new_text, new_selected_range);
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let dir = self.state.locale().direction();
        let masked = self.state.is_active_field_masked();
        let field = self.state.active_text_field()?;
        let mut input = field_text::LineText::of_input(&field);
        input.masked = masked;
        let line = field_text::FieldLine::layout(&input, Hsla::default(), window);
        let span = line.screen_span(range_utf16, field.scroll, dir);
        let height = field_text::CARET_HEIGHT;
        let top = f32::from(element_bounds.origin.y)
            + (f32::from(element_bounds.size.height) - height) / 2.0;
        Some(Bounds::new(
            Point::new(px(span.start), px(top)),
            size(px(span.end - span.start), px(height)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let dir = self.state.locale().direction();
        let masked = self.state.is_active_field_masked();
        let field = self.state.active_text_field()?;
        let mut input = field_text::LineText::of_input(&field);
        input.masked = masked;
        input.focused = self.search_focus.is_focused(window);
        let line = field_text::FieldLine::layout(&input, Hsla::default(), window);
        Some(line.utf16_for_screen_x(f32::from(point.x), field.scroll, dir))
    }
}
