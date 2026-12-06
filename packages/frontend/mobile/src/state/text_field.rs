//! UTF-16 editing of the single-line text fields of the shell.

use std::ops::Range;

use affine_client::SignInStep;

use super::{CLOUD_FIELD_TEXT_SIZE, MobileAppState, MobileRoute, MobileSheet, SignInField};

/// Where a caret key moves the caret of a text field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CaretMove {
    /// One character back (`Left` in a left-to-right field).
    Back,
    /// One character forward.
    Forward,
    Start,
    End,
    /// Select the whole text.
    All,
}

/// Font size of the `Search` query.
pub(crate) const SEARCH_TEXT_SIZE: f32 = 14.0;
/// Font size of the `WorkspaceDrawer` filter.
pub(crate) const DRAWER_FILTER_TEXT_SIZE: f32 = 13.0;

/// Horizontal scroll of a single-line field: how far its text line moves toward the end, and
/// the window-space start edge and width of the line at the last paint.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FieldScroll {
    pub offset: f32,
    pub origin_x: f32,
    pub visible_width: f32,
}

impl FieldScroll {
    /// The offset that shows `start..end` of a `content_width` line and moves the text as little
    /// as possible. A line that was never measured does not scroll.
    pub(crate) fn revealing(self, start: f32, end: f32, content_width: f32) -> f32 {
        if self.visible_width <= 0.0 {
            return 0.0;
        }
        let mut offset = self.offset;
        if end > offset + self.visible_width {
            offset = end - self.visible_width;
        }
        if start < offset {
            offset = start;
        }
        offset.clamp(0.0, (content_width - self.visible_width).max(0.0))
    }
}

/// Mutable view of one text field: its text, UTF-16 selection, and IME preedit range.
pub(crate) struct TextFieldMut<'a> {
    pub text: &'a mut String,
    pub selection: &'a mut Range<usize>,
    /// The active end of the selection is its start, and the anchor its end.
    pub reversed: &'a mut bool,
    pub preedit: &'a mut Option<Range<usize>>,
    pub text_size: f32,
    /// Where the text line of the field was at the last paint.
    pub scroll: FieldScroll,
}

impl TextFieldMut<'_> {
    fn clamp(&self, range: Range<usize>) -> Range<usize> {
        let total = self.text.encode_utf16().count();
        let start = range.start.min(total);
        start..range.end.min(total).max(start)
    }

    fn bytes(&self, range: &Range<usize>) -> Range<usize> {
        utf16_to_byte(self.text, range.start)..utf16_to_byte(self.text, range.end)
    }

    /// The text of `range`, and `range` clamped to the text.
    pub fn text_for_range(&self, range: Range<usize>) -> (String, Range<usize>) {
        let range = self.clamp(range);
        (self.text[self.bytes(&range)].to_string(), range)
    }

    pub fn selected_range(&self) -> Range<usize> {
        self.clamp(self.selection.clone())
    }

    pub fn len_utf16(&self) -> usize {
        self.text.encode_utf16().count()
    }

    /// Select `range` with the active end at its end, clamped to the text and widened to whole
    /// characters.
    pub fn select(&mut self, range: Range<usize>) {
        self.select_from(range.start, range.end);
    }

    /// Select from `anchor` to the active end `head`, clamped and widened as [`Self::select`].
    fn select_from(&mut self, anchor: usize, head: usize) {
        let range = self.clamp(anchor.min(head)..anchor.max(head));
        let start = self.text[..utf16_to_byte(self.text, range.start)]
            .encode_utf16()
            .count();
        let end = self.text[..utf16_to_byte(self.text, range.end)]
            .encode_utf16()
            .count();
        *self.selection = start..end;
        *self.reversed = head < anchor;
        *self.preedit = None;
    }

    /// Move the caret, or with `extend` move the active end of the selection and keep its
    /// anchor, so the selection shrinks back over the anchor and grows on its other side.
    pub fn move_caret(&mut self, to: CaretMove, extend: bool) {
        let selected = self.selected_range();
        let end = self.len_utf16();
        let step = |offset: usize, back: bool| {
            let byte = utf16_to_byte(self.text, offset);
            let ch = if back {
                self.text[..byte].chars().next_back()
            } else {
                self.text[byte..].chars().next()
            };
            let width = ch.map_or(0, char::len_utf16);
            if back {
                offset.saturating_sub(width)
            } else {
                offset + width
            }
        };
        let (anchor, head) = if *self.reversed {
            (selected.end, selected.start)
        } else {
            (selected.start, selected.end)
        };
        let (anchor, head) = match (to, extend) {
            (CaretMove::All, _) => (0, end),
            (CaretMove::Back, true) => (anchor, step(head, true)),
            (CaretMove::Forward, true) => (anchor, step(head, false)),
            (CaretMove::Start, true) => (anchor, 0),
            (CaretMove::End, true) => (anchor, end),
            (CaretMove::Back, false) if !selected.is_empty() => (selected.start, selected.start),
            (CaretMove::Forward, false) if !selected.is_empty() => (selected.end, selected.end),
            (CaretMove::Back, false) => {
                let at = step(selected.start, true);
                (at, at)
            }
            (CaretMove::Forward, false) => {
                let at = step(selected.end, false);
                (at, at)
            }
            (CaretMove::Start, false) => (0, 0),
            (CaretMove::End, false) => (end, end),
        };
        self.select_from(anchor, head);
    }

    /// Commit `new_text` over `range`, else over the preedit, else over the selection.
    pub fn replace(&mut self, range: Option<Range<usize>>, new_text: &str) {
        let target = range
            .or_else(|| self.preedit.take())
            .unwrap_or_else(|| self.selection.clone());
        let target = self.clamp(target);
        let bytes = self.bytes(&target);
        self.text.replace_range(bytes, new_text);
        let caret = target.start + new_text.encode_utf16().count();
        *self.selection = caret..caret;
        *self.reversed = false;
        *self.preedit = None;
    }

    /// Show the composition `new_text` over `range`, else over the preedit, else over the
    /// selection, and select `new_selected` inside it.
    pub fn replace_and_mark(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected: Option<Range<usize>>,
    ) {
        let target = range
            .or_else(|| self.preedit.clone())
            .unwrap_or_else(|| self.selection.clone());
        let target = self.clamp(target);
        let bytes = self.bytes(&target);
        self.text.replace_range(bytes, new_text);
        let start = target.start;
        let end = start + new_text.encode_utf16().count();
        *self.preedit = (end > start).then_some(start..end);
        *self.selection = new_selected.map_or(end..end, |r| (start + r.start)..(start + r.end));
        *self.reversed = false;
    }

    /// Delete the selection, else the character before (`backward`) or after the caret.
    pub fn delete(&mut self, backward: bool) {
        *self.preedit = None;
        let selected = self.selected_range();
        let (bytes, caret) = if !selected.is_empty() {
            (self.bytes(&selected), selected.start)
        } else if backward {
            let end = utf16_to_byte(self.text, selected.start);
            let Some((start, _)) = self.text[..end].char_indices().next_back() else {
                return;
            };
            (start..end, self.text[..start].encode_utf16().count())
        } else {
            let start = utf16_to_byte(self.text, selected.start);
            let Some(ch) = self.text[start..].chars().next() else {
                return;
            };
            (
                start..start + ch.len_utf8(),
                self.text[..start].encode_utf16().count(),
            )
        };
        self.text.replace_range(bytes, "");
        *self.selection = caret..caret;
        *self.reversed = false;
    }
}

enum ActiveTextField {
    Search,
    Drawer,
    InviteEmail,
    Cloud(SignInField),
}

impl MobileAppState {
    fn active_text_field_kind(&self) -> Option<ActiveTextField> {
        Some(match self.active_sheet {
            MobileSheet::SignIn => {
                let field = match self.cloud.sign_in_flow.as_ref().map(|flow| flow.step()) {
                    Some(SignInStep::EnteringPassword { .. }) => SignInField::Password,
                    Some(SignInStep::EnteringCode { .. }) => SignInField::Code,
                    Some(SignInStep::SolvingCaptcha { .. }) => SignInField::Captcha,
                    _ => self.cloud.sign_in_focused_field,
                };
                ActiveTextField::Cloud(field)
            }
            MobileSheet::AddServer => ActiveTextField::Cloud(SignInField::ServerUrl),
            MobileSheet::Members => ActiveTextField::InviteEmail,
            MobileSheet::WorkspaceDrawer => ActiveTextField::Drawer,
            _ if self.route == MobileRoute::Search => ActiveTextField::Search,
            _ => return None,
        })
    }

    pub(crate) fn active_marked_text_range(&self) -> Option<Range<usize>> {
        let preedit = match self.active_text_field_kind()? {
            ActiveTextField::Search => &self.search_preedit,
            ActiveTextField::Drawer => &self.drawer_filter_preedit,
            ActiveTextField::InviteEmail => &self.collab.invite_email.preedit,
            ActiveTextField::Cloud(SignInField::Email) => &self.cloud.email_field.preedit,
            ActiveTextField::Cloud(SignInField::Password) => &self.cloud.password_field.preedit,
            ActiveTextField::Cloud(SignInField::Code) => &self.cloud.code_field.preedit,
            ActiveTextField::Cloud(SignInField::Captcha) => &self.cloud.captcha_field.preedit,
            ActiveTextField::Cloud(SignInField::ServerUrl) => &self.cloud.server_url_field.preedit,
        };
        preedit.clone()
    }

    pub(crate) fn active_text_field(&mut self) -> Option<TextFieldMut<'_>> {
        let field = match self.active_text_field_kind()? {
            ActiveTextField::Search => {
                return Some(TextFieldMut {
                    text: &mut self.search_query,
                    selection: &mut self.search_selection,
                    reversed: &mut self.search_reversed,
                    preedit: &mut self.search_preedit,
                    text_size: SEARCH_TEXT_SIZE,
                    scroll: self.search_scroll,
                });
            }
            ActiveTextField::Drawer => {
                return Some(TextFieldMut {
                    text: &mut self.drawer_filter,
                    selection: &mut self.drawer_filter_selection,
                    reversed: &mut self.drawer_filter_reversed,
                    preedit: &mut self.drawer_filter_preedit,
                    text_size: DRAWER_FILTER_TEXT_SIZE,
                    scroll: self.drawer_filter_scroll,
                });
            }
            ActiveTextField::InviteEmail => &mut self.collab.invite_email,
            ActiveTextField::Cloud(SignInField::Email) => &mut self.cloud.email_field,
            ActiveTextField::Cloud(SignInField::Password) => &mut self.cloud.password_field,
            ActiveTextField::Cloud(SignInField::Code) => &mut self.cloud.code_field,
            ActiveTextField::Cloud(SignInField::Captcha) => &mut self.cloud.captcha_field,
            ActiveTextField::Cloud(SignInField::ServerUrl) => &mut self.cloud.server_url_field,
        };
        Some(field.as_mut(CLOUD_FIELD_TEXT_SIZE))
    }
}

/// Convert a UTF-16 offset to a UTF-8 boundary. Round up inside a surrogate pair.
pub(crate) fn utf16_to_byte(text: &str, utf16_offset: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if units >= utf16_offset {
            return byte_idx;
        }
        units += ch.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field<'a>(
        text: &'a mut String,
        selection: &'a mut Range<usize>,
        reversed: &'a mut bool,
        preedit: &'a mut Option<Range<usize>>,
    ) -> TextFieldMut<'a> {
        TextFieldMut {
            text,
            selection,
            reversed,
            preedit,
            text_size: SEARCH_TEXT_SIZE,
            scroll: FieldScroll::default(),
        }
    }

    #[test]
    fn utf16_offsets_round_up_inside_surrogate_pairs() {
        for (text, offsets) in [
            ("A😀B", &[0, 1, 5, 5, 6, 6][..]),
            ("😀", &[0, 4, 4, 4][..]),
            ("é中", &[0, 2, 5, 5][..]),
            ("", &[0, 0][..]),
        ] {
            for (offset, &expected) in offsets.iter().enumerate() {
                assert_eq!(
                    utf16_to_byte(text, offset),
                    expected,
                    "{text:?} at {offset}"
                );
            }
        }
    }

    #[test]
    fn edits_compose_commit_delete_and_move_the_caret_from_its_anchor_by_utf16_ranges() {
        enum Edit {
            Mark(&'static str),
            Commit(&'static str),
            Delete(bool),
            Select(Range<usize>),
            Move(CaretMove, bool),
        }
        let cases: [(&str, &[Edit], &str, Range<usize>, Option<Range<usize>>); 13] = [
            (
                "Sync",
                &[
                    Edit::Select(2..2),
                    Edit::Move(CaretMove::Back, true),
                    Edit::Move(CaretMove::Forward, true),
                    Edit::Commit("X"),
                ],
                "SyXnc",
                3..3,
                None,
            ),
            (
                "",
                &[Edit::Mark("s"), Edit::Mark("sh"), Edit::Commit("书")],
                "书",
                1..1,
                None,
            ),
            ("A😀", &[Edit::Delete(true)], "A", 1..1, None),
            (
                "A😀B",
                &[Edit::Select(1..1), Edit::Delete(false)],
                "AB",
                1..1,
                None,
            ),
            (
                "abc",
                &[Edit::Select(0..2), Edit::Delete(true)],
                "c",
                0..0,
                None,
            ),
            ("x", &[Edit::Mark("中文")], "x中文", 3..3, Some(1..3)),
            (
                "Syc",
                &[Edit::Move(CaretMove::Back, false), Edit::Commit("n")],
                "Sync",
                3..3,
                None,
            ),
            (
                "A😀B",
                &[
                    Edit::Move(CaretMove::Back, false),
                    Edit::Move(CaretMove::Back, true),
                ],
                "A😀B",
                1..3,
                None,
            ),
            (
                "abc",
                &[
                    Edit::Move(CaretMove::Start, false),
                    Edit::Move(CaretMove::Forward, false),
                    Edit::Move(CaretMove::End, true),
                    Edit::Commit("Z"),
                ],
                "aZ",
                2..2,
                None,
            ),
            (
                "abc",
                &[
                    Edit::Select(2..2),
                    Edit::Move(CaretMove::Back, true),
                    Edit::Move(CaretMove::Forward, true),
                    Edit::Commit("X"),
                ],
                "abXc",
                3..3,
                None,
            ),
            (
                "abcd",
                &[
                    Edit::Select(2..2),
                    Edit::Move(CaretMove::Forward, true),
                    Edit::Move(CaretMove::Back, true),
                    Edit::Move(CaretMove::Back, true),
                    Edit::Move(CaretMove::Back, true),
                    Edit::Delete(true),
                ],
                "cd",
                0..0,
                None,
            ),
            (
                "abc",
                &[Edit::Move(CaretMove::All, false), Edit::Commit("x")],
                "x",
                1..1,
                None,
            ),
            (
                "abc",
                &[
                    Edit::Move(CaretMove::All, false),
                    Edit::Move(CaretMove::Back, false),
                    Edit::Move(CaretMove::Forward, false),
                ],
                "abc",
                1..1,
                None,
            ),
        ];
        for (initial, edits, text, selection, preedit) in cases {
            let mut t = initial.to_string();
            let end = t.encode_utf16().count();
            let (mut sel, mut rev, mut pre) = (end..end, false, None);
            let mut f = field(&mut t, &mut sel, &mut rev, &mut pre);
            for edit in edits {
                match edit {
                    Edit::Mark(s) => f.replace_and_mark(None, s, None),
                    Edit::Commit(s) => f.replace(None, s),
                    Edit::Delete(backward) => f.delete(*backward),
                    Edit::Select(r) => *f.selection = r.clone(),
                    Edit::Move(to, extend) => f.move_caret(*to, *extend),
                }
            }
            assert_eq!(
                (f.text.as_str(), f.selection.clone(), f.preedit.clone()),
                (text, selection, preedit),
                "{initial:?}"
            );
        }
    }

    #[test]
    fn field_scroll_reveals_the_active_end_and_moves_the_text_as_little_as_possible() {
        // `(offset, visible width, reveal start, reveal end, content width, new offset)`
        let cases = [
            // A line that fits never scrolls.
            (0.0, 200.0, 120.0, 122.0, 122.0, 0.0),
            // `End` on a long line: the caret lands on the end edge.
            (0.0, 200.0, 390.0, 392.0, 392.0, 192.0),
            // A caret step back inside the view keeps the text still.
            (192.0, 200.0, 380.0, 382.0, 392.0, 192.0),
            // A caret step back past the start edge scrolls just enough.
            (192.0, 200.0, 180.0, 182.0, 392.0, 180.0),
            // `Home` scrolls back to the start.
            (192.0, 200.0, 0.0, 2.0, 392.0, 0.0),
            // A deleted tail never leaves empty space at the end.
            (192.0, 200.0, 250.0, 252.0, 300.0, 100.0),
            // A line that was never measured does not scroll.
            (0.0, 0.0, 390.0, 392.0, 392.0, 0.0),
        ];
        for (offset, visible_width, start, end, content, expected) in cases {
            let scroll = FieldScroll {
                offset,
                origin_x: 0.0,
                visible_width,
            };
            assert_eq!(
                scroll.revealing(start, end, content),
                expected,
                "{offset} {visible_width} {start}..{end} of {content}"
            );
        }
    }
}
