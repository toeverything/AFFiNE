//! Platform text input for a field that keeps its text in one [`Utf16ImeBuffer`].
//!
//! A host implements [`SingleLineImeHost`] and calls [`impl_single_line_ime!`](crate::impl_single_line_ime),
//! which writes every method of `ui::EntityInputHandler` from it.

use std::{borrow::Cow, ops::Range};

use ui::{Bounds, Context, Pixels, Point, Window};

use crate::inline_input::Utf16ImeBuffer;

/// The parts of a text field that the platform input method reads and edits.
pub trait SingleLineImeHost: 'static + Sized {
    /// When true, an empty composition replaces its range (deletes the text there) instead of
    /// ending the composition.
    const REPLACE_EMPTY_PREEDIT: bool = false;

    fn ime_buffer(&self) -> &Utf16ImeBuffer;

    /// Applies `edit` to the buffer, then tells the host that the text or the selection changed.
    fn ime_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Utf16ImeBuffer),
    );

    /// Window bounds of the displayed UTF-16 `range`, for the candidate window.
    fn ime_bounds_for_range(
        &mut self,
        range: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>>;

    /// While false, the input method reads the text and cancels any active composition on
    /// `unmark_text`, but makes no text edit and gets no geometry.
    fn ime_enabled(&self) -> bool {
        true
    }

    /// Clears an active composition without emitting a text-change edit when `unmark_text` runs
    /// while [`Self::ime_enabled`] is false.
    ///
    /// The default delegates to [`Self::ime_edit`]; hosts that guard `ime_edit` with an enabled
    /// check or emit change callbacks must override this to cancel preedit silently without side
    /// effects.
    fn ime_cancel_preedit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ime_edit(window, cx, |buffer| {
            buffer.cancel_preedit();
        });
    }

    /// Displayed text that `range` covers, with the exact range in `adjusted`.
    fn ime_text(&self, range: Range<usize>, adjusted: &mut Option<Range<usize>>) -> String {
        let (text, covered) = self.ime_buffer().text_for_range(range);
        *adjusted = Some(covered);
        text
    }

    /// Text that a replacement inserts, or `None` to drop the replacement.
    fn ime_accept<'a>(&self, text: &'a str) -> Option<Cow<'a, str>> {
        Some(Cow::Borrowed(text))
    }

    /// Displayed UTF-16 offset under the window point `point`.
    fn ime_character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// Implements `ui::EntityInputHandler` for a [`SingleLineImeHost`].
#[macro_export]
macro_rules! impl_single_line_ime {
    ($host:ty) => {
        impl $crate::__ui::EntityInputHandler for $host {
            fn text_for_range(
                &mut self,
                range: ::std::ops::Range<usize>,
                adjusted: &mut ::std::option::Option<::std::ops::Range<usize>>,
                _: &mut $crate::__ui::Window,
                _: &mut $crate::__ui::Context<Self>,
            ) -> ::std::option::Option<::std::string::String> {
                ::std::option::Option::Some($crate::SingleLineImeHost::ime_text(
                    self, range, adjusted,
                ))
            }

            fn selected_text_range(
                &mut self,
                _: bool,
                _: &mut $crate::__ui::Window,
                _: &mut $crate::__ui::Context<Self>,
            ) -> ::std::option::Option<$crate::__ui::UTF16Selection> {
                let (range, reversed) =
                    $crate::SingleLineImeHost::ime_buffer(self).shown_selection();
                ::std::option::Option::Some($crate::__ui::UTF16Selection { range, reversed })
            }

            fn marked_text_range(
                &self,
                _: &mut $crate::__ui::Window,
                _: &mut $crate::__ui::Context<Self>,
            ) -> ::std::option::Option<::std::ops::Range<usize>> {
                $crate::SingleLineImeHost::ime_buffer(self).marked_range()
            }

            fn unmark_text(
                &mut self,
                window: &mut $crate::__ui::Window,
                cx: &mut $crate::__ui::Context<Self>,
            ) {
                if $crate::SingleLineImeHost::ime_enabled(self) {
                    $crate::SingleLineImeHost::ime_edit(self, window, cx, |buffer| {
                        buffer.unmark();
                    });
                } else if $crate::SingleLineImeHost::ime_buffer(self).composing() {
                    $crate::SingleLineImeHost::ime_cancel_preedit(self, window, cx);
                }
            }

            fn replace_text_in_range(
                &mut self,
                range: ::std::option::Option<::std::ops::Range<usize>>,
                text: &str,
                window: &mut $crate::__ui::Window,
                cx: &mut $crate::__ui::Context<Self>,
            ) {
                if !$crate::SingleLineImeHost::ime_enabled(self) {
                    return;
                }
                let ::std::option::Option::Some(text) =
                    $crate::SingleLineImeHost::ime_accept(self, text)
                else {
                    return;
                };
                $crate::SingleLineImeHost::ime_edit(self, window, cx, |buffer| {
                    buffer.replace(range, &text);
                });
            }

            fn replace_and_mark_text_in_range(
                &mut self,
                range: ::std::option::Option<::std::ops::Range<usize>>,
                text: &str,
                selected: ::std::option::Option<::std::ops::Range<usize>>,
                window: &mut $crate::__ui::Window,
                cx: &mut $crate::__ui::Context<Self>,
            ) {
                if !$crate::SingleLineImeHost::ime_enabled(self) {
                    return;
                }
                $crate::SingleLineImeHost::ime_edit(self, window, cx, |buffer| {
                    if <Self as $crate::SingleLineImeHost>::REPLACE_EMPTY_PREEDIT && text.is_empty()
                    {
                        buffer.replace(range, text);
                    } else {
                        buffer.mark(range, text, selected);
                    }
                });
            }

            fn bounds_for_range(
                &mut self,
                range: ::std::ops::Range<usize>,
                element_bounds: $crate::__ui::Bounds<$crate::__ui::Pixels>,
                window: &mut $crate::__ui::Window,
                cx: &mut $crate::__ui::Context<Self>,
            ) -> ::std::option::Option<$crate::__ui::Bounds<$crate::__ui::Pixels>> {
                if !$crate::SingleLineImeHost::ime_enabled(self) {
                    return ::std::option::Option::None;
                }
                $crate::SingleLineImeHost::ime_bounds_for_range(
                    self,
                    range,
                    element_bounds,
                    window,
                    cx,
                )
            }

            fn character_index_for_point(
                &mut self,
                point: $crate::__ui::Point<$crate::__ui::Pixels>,
                window: &mut $crate::__ui::Window,
                cx: &mut $crate::__ui::Context<Self>,
            ) -> ::std::option::Option<usize> {
                if !$crate::SingleLineImeHost::ime_enabled(self) {
                    return ::std::option::Option::None;
                }
                $crate::SingleLineImeHost::ime_character_index_for_point(self, point, window, cx)
            }

            fn set_selected_text_range(
                &mut self,
                range: ::std::ops::Range<usize>,
                window: &mut $crate::__ui::Window,
                cx: &mut $crate::__ui::Context<Self>,
            ) {
                if $crate::SingleLineImeHost::ime_enabled(self) {
                    $crate::SingleLineImeHost::ime_edit(self, window, cx, |buffer| {
                        buffer.select(range)
                    });
                }
            }

            fn text_length_utf16(
                &mut self,
                _: &mut $crate::__ui::Window,
                _: &mut $crate::__ui::Context<Self>,
            ) -> ::std::option::Option<usize> {
                ::std::option::Option::Some(
                    $crate::SingleLineImeHost::ime_buffer(self).display_utf16_len(),
                )
            }
        }
    };
}
