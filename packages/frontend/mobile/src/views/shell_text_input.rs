//! Input handler for the shell text fields.

use std::ops::Range;

use ui::{
    Bounds, Context, EntityInputHandler, Hsla, Pixels, Point, UTF16Selection, Window, px, size,
};

use super::{MobileShellView, field_text};
use crate::{locale_format, state::MobileSheet};
use affine_client::SignInStep;

impl MobileShellView {
    /// `text` as a one-line field takes it, as a paste would otherwise break the line: the field
    /// of a property value or a cell of `Doc Info` turns each line break into a space, and the
    /// fields of `Sign in`, `Add server`, the invitation email, and the `Search` query drop them,
    /// as an HTML text, email, URL, search, or password input does.
    fn single_line_text<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        if !text.contains(['\r', '\n']) {
            return text.into();
        }
        if self.state.doc_property_field_shown() {
            text.replace("\r\n", " ").replace(['\r', '\n'], " ").into()
        } else if matches!(
            self.state.active_sheet,
            MobileSheet::SignIn | MobileSheet::AddServer | MobileSheet::Members
        ) || (self.state.active_sheet == MobileSheet::None
            && self.state.route == crate::state::MobileRoute::Search)
        {
            text.replace(['\r', '\n'], "").into()
        } else {
            text.into()
        }
    }

    /// Submits the one-line field that takes text, as its `Enter` key or the return key of a
    /// soft keyboard does: it writes a property value, adds the server, or does the step of
    /// `Sign in` that the field belongs to. Returns `false` when no one-line field shows.
    pub(super) fn submit_single_line_field(&mut self, cx: &mut Context<Self>) -> bool {
        if self.state.doc_property_field_shown() {
            let now_ms = self.now_ms(cx);
            self.commit_doc_property_field(now_ms);
            return true;
        }
        match self.state.active_sheet {
            MobileSheet::AddServer => self.submit_add_server_action(cx),
            MobileSheet::SignIn => {
                // A busy step disables its submit button, so a return does nothing either.
                if self.state.cloud.native_sign_in_busy || self.state.cloud.cloud_request_in_flight
                {
                    return true;
                }
                match self.state.cloud.sign_in_step() {
                    None
                    | Some(
                        SignInStep::Idle
                        | SignInStep::WaitingOAuth { .. }
                        | SignInStep::Authenticated,
                    ) => self.submit_email_action(cx),
                    Some(SignInStep::EnteringPassword { .. } | SignInStep::EnteringCode { .. }) => {
                        self.submit_sign_in_secret_action(cx)
                    }
                    Some(SignInStep::SolvingCaptcha { .. }) => self.submit_captcha_action(cx),
                    Some(SignInStep::WaitingMagicLink { .. }) => {}
                }
            }
            _ => return false,
        }
        true
    }
}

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
        self.state.active_marked_text_range()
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
        // The return key of a soft keyboard types a line break: it submits a one-line field.
        if matches!(text, "\n" | "\r" | "\r\n") && self.submit_single_line_field(cx) {
            return cx.notify();
        }
        let line = self.single_line_text(text);
        // A lone return in a field that it does not submit changes nothing.
        if line.is_empty() && !text.is_empty() {
            return;
        }
        if let Some(mut field) = self.state.active_text_field() {
            field.replace(range, &line);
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
        let new_text = self.single_line_text(new_text);
        if let Some(mut field) = self.state.active_text_field() {
            field.replace_and_mark(range, &new_text, new_selected_range);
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
        let dir = locale_format::direction(self.state.locale());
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
        let dir = locale_format::direction(self.state.locale());
        let masked = self.state.is_active_field_masked();
        let field = self.state.active_text_field()?;
        let mut input = field_text::LineText::of_input(&field);
        input.masked = masked;
        input.focused = self.search_focus.is_focused(window);
        let line = field_text::FieldLine::layout(&input, Hsla::default(), window);
        Some(line.utf16_for_screen_x(f32::from(point.x), field.scroll, dir))
    }
}
