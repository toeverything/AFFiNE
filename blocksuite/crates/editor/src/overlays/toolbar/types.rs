use std::ops::Range;

use blocksuite_playground_doc::read::{RichText, TextAlign as BlockAlign};
use y_octo::{Any, TextDeltaOp, TextInsert};

use crate::block_flow::FlowRect;
use crate::i18n::{Key, Locale};
use crate::inline_input::Utf16ImeBuffer;

/// An action of the formatting toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FormatAction {
    TurnInto,
    Align,
    Bold,
    Italic,
    Underline,
    Strike,
    Code,
    InlineEquation,
    Highlight,
    Link,
    CreateTable,
    AlignLeft,
    AlignCenter,
    AlignRight,
    CreateLinkedDoc,
    More,
}

/// Command inside the desktop formatting toolbar's `More (...)` dropdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FormatMoreAction {
    Copy,
    CopyMarkdown,
    CopyLink,
    Duplicate,
    Delete,
}

/// Active input field inside the formatting toolbar's dual-field `Text` + `Link` editor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LinkEditField {
    Text,
    #[default]
    Url,
}

impl FormatAction {
    /// Full desktop toolbar buttons in BlockSuite score order (`Turn into` │ `Align ▾` │
    /// `B I U S Code TeX Link` │ `Highlight ▾` │ `Create Table` `Create Linked Doc` │ `⋮ More`).
    pub const ALL: [Self; 13] = [
        Self::TurnInto,
        Self::Align,
        Self::Bold,
        Self::Italic,
        Self::Underline,
        Self::Strike,
        Self::Code,
        Self::InlineEquation,
        Self::Link,
        Self::Highlight,
        Self::CreateTable,
        Self::CreateLinkedDoc,
        Self::More,
    ];

    /// Compact subset for narrow (`< 460 px`) viewports so every button stays `>= 24 px`.
    pub const COMPACT: [Self; 9] = [
        Self::TurnInto,
        Self::Align,
        Self::Bold,
        Self::Italic,
        Self::Underline,
        Self::Strike,
        Self::Code,
        Self::Highlight,
        Self::Link,
    ];

    /// Last segment of the button's snapshot id.
    pub fn id(self) -> &'static str {
        match self {
            Self::TurnInto => "turn_into",
            Self::Align => "align",
            Self::Bold => "bold",
            Self::Italic => "italic",
            Self::Underline => "underline",
            Self::Strike => "strike",
            Self::Code => "code",
            Self::InlineEquation => "inline_equation",
            Self::Highlight => "highlight",
            Self::Link => "link",
            Self::CreateTable => "create_table",
            Self::AlignLeft => "align_left",
            Self::AlignCenter => "align_center",
            Self::AlignRight => "align_right",
            Self::CreateLinkedDoc => "create_linked_doc",
            Self::More => "more",
        }
    }

    /// The tooltip and menu label of the action in `locale`.
    pub fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::TurnInto => Key::EditorFormatToolbarTurnInto,
            Self::Align => Key::EditorFormatToolbarAlign,
            Self::Bold => Key::EditorCommonBold,
            Self::Italic => Key::EditorCommonItalic,
            Self::Underline => Key::EditorCommonUnderline,
            Self::Strike => Key::EditorCommonStrikethrough,
            Self::Code => Key::EditorFormatToolbarInlineCode,
            Self::InlineEquation => Key::EditorFormatToolbarInlineEquation,
            Self::Highlight => Key::EditorCommonHighlight,
            Self::Link => Key::EditorCommonLink,
            Self::CreateTable => Key::EditorFormatToolbarCreateTable,
            Self::AlignLeft => Key::EditorCommonAlignLeft,
            Self::AlignCenter => Key::EditorCommonAlignCenter,
            Self::AlignRight => Key::EditorCommonAlignRight,
            Self::CreateLinkedDoc => Key::EditorFormatToolbarCreateLinkedDoc,
            Self::More => Key::EditorCommonMore,
        }
        .t(locale)
    }

    pub(in crate::overlays) fn icon(self) -> Option<&'static str> {
        match self {
            Self::TurnInto => Some("TextIcon"),
            Self::Align => None,
            Self::Bold => Some("BoldIcon"),
            Self::Italic => Some("ItalicIcon"),
            Self::Underline => Some("UnderLineIcon"),
            Self::Strike => Some("StrikeThroughIcon"),
            Self::Code => Some("CodeIcon"),
            Self::InlineEquation => None,
            Self::Highlight => None,
            Self::Link => Some("LinkIcon"),
            Self::CreateTable => None,
            Self::AlignLeft | Self::AlignCenter | Self::AlignRight => None,
            Self::CreateLinkedDoc => Some("LinkedPageIcon"),
            Self::More => None,
        }
    }

    /// Inline attribute the action toggles, if it is a mark.
    pub(in crate::overlays) fn mark_key(self) -> Option<&'static str> {
        match self {
            Self::Bold => Some("bold"),
            Self::Italic => Some("italic"),
            Self::Underline => Some("underline"),
            Self::Strike => Some("strike"),
            Self::Code => Some("code"),
            _ => None,
        }
    }

    pub(in crate::overlays) fn align(self) -> Option<BlockAlign> {
        match self {
            Self::AlignLeft => Some(BlockAlign::Left),
            Self::AlignCenter => Some(BlockAlign::Center),
            Self::AlignRight => Some(BlockAlign::Right),
            _ => None,
        }
    }
}

/// Active dropdown submenu attached to the desktop formatting toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarSubmenu {
    TurnInto,
    Align,
    Highlight,
    More,
}

/// Marks carried by every unit of a text range.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarkState {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    /// The link shared by the whole range.
    pub link: Option<String>,
    /// Foreground text highlight CSS variable shared by the whole range.
    pub color: Option<String>,
    /// Background highlight CSS variable shared by the whole range.
    pub background: Option<String>,
}

impl MarkState {
    pub(in crate::overlays) fn has(&self, key: &str) -> bool {
        match key {
            "bold" => self.bold,
            "italic" => self.italic,
            "underline" => self.underline,
            "strike" => self.strike,
            "code" => self.code,
            _ => false,
        }
    }

    /// True once every boolean mark is `false` and every optional attribute is `None` (absorbing
    /// element for mark intersection across multiple blocks).
    pub fn is_all_cleared(&self) -> bool {
        *self == Self::default()
    }
}

/// Marks that hold across the whole UTF-16 range `start..end` of `text`: a mark counts only
/// when every unit of the range carries it. An empty range carries none.
pub fn marks_in_range(text: &RichText, start: usize, end: usize) -> MarkState {
    MarkState::from_delta_range(&text.delta, start, end)
}

impl MarkState {
    pub(crate) fn from_delta_range(delta: &[TextDeltaOp], start: usize, end: usize) -> Self {
        let mut state = MarkState::default();
        let mut covered = false;
        let mut link: Option<Option<&str>> = None;
        let mut color: Option<Option<&str>> = None;
        let mut background: Option<Option<&str>> = None;
        let mut offset = 0_usize;
        let mut all = [true; 5];
        const KEYS: [&str; 5] = ["bold", "italic", "underline", "strike", "code"];
        fn merge_opt<'a>(
            acc: Option<Option<&'a str>>,
            cur: Option<&'a str>,
        ) -> Option<Option<&'a str>> {
            match acc {
                None => Some(cur),
                Some(shared) if shared == cur => Some(shared),
                Some(_) => Some(None),
            }
        }
        for op in delta {
            let TextDeltaOp::Insert { insert, format } = op else {
                continue;
            };
            let len = match insert {
                TextInsert::Text(text) => text.encode_utf16().count(),
                TextInsert::Embed(_) => 1,
            };
            let (op_start, op_end) = (offset, offset + len);
            offset = op_end;
            if op_end <= start || op_start >= end || len == 0 {
                continue;
            }
            covered = true;
            for (index, key) in KEYS.iter().enumerate() {
                let on = format
                    .as_ref()
                    .is_some_and(|attrs| attrs.get(*key) == Some(&Any::True));
                all[index] &= on;
            }
            let str_attr = |key: &str| {
                format.as_ref().and_then(|attrs| match attrs.get(key) {
                    Some(Any::String(v)) if !v.is_empty() => Some(v.as_str()),
                    _ => None,
                })
            };
            link = merge_opt(link, str_attr("link"));
            color = merge_opt(color, str_attr("color"));
            background = merge_opt(background, str_attr("background"));
        }
        if covered {
            state.bold = all[0];
            state.italic = all[1];
            state.underline = all[2];
            state.strike = all[3];
            state.code = all[4];
            state.link = link.flatten().map(str::to_owned);
            state.color = color.flatten().map(str::to_owned);
            state.background = background.flatten().map(str::to_owned);
        }
        state
    }
}

/// A text range inside one block, as hosts and tests hand it to
/// [`OverlayEvent::SetSelection`]. `start_utf16` is the anchor and `end_utf16` the focus,
/// so a backward selection has `end < start`. The view turns it into the editor's
/// document selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveSelection {
    pub block_id: String,
    pub start_utf16: usize,
    pub end_utf16: usize,
}

impl ActiveSelection {
    pub fn caret(block_id: impl Into<String>, utf16_offset: usize) -> Self {
        Self {
            block_id: block_id.into(),
            start_utf16: utf16_offset,
            end_utf16: utf16_offset,
        }
    }

    pub fn is_collapsed(&self) -> bool {
        self.start_utf16 == self.end_utf16
    }

    /// The selected range as `(low, high)`.
    pub fn range(&self) -> (usize, usize) {
        (
            self.start_utf16.min(self.end_utf16),
            self.start_utf16.max(self.end_utf16),
        )
    }
}

/// URL / single-line field attached to the formatting toolbar or equation editor.
/// Delegates all UTF-16 and IME editing state to the shared [`Utf16ImeBuffer`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkBar {
    pub input: Utf16ImeBuffer,
    /// Screen-space box of the field as last laid out.
    pub(in crate::overlays) bounds: Option<FlowRect>,
}

impl LinkBar {
    pub fn new(url: String) -> Self {
        Self {
            input: Utf16ImeBuffer::new(url, false),
            bounds: None,
        }
    }

    /// The text as committed so far, without a running composition.
    pub fn url(&self) -> &str {
        self.input.text()
    }

    /// The field's text as shown: committed text with a running composition in place.
    pub fn text(&self) -> String {
        self.input.display_text()
    }

    /// The selection as shown, and whether its caret is at its start.
    pub fn shown_selection(&self) -> (Range<usize>, bool) {
        self.input.shown_selection()
    }

    /// Range of the shown text a running composition covers.
    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.input.marked_range()
    }

    pub fn composing(&self) -> bool {
        self.input.composing()
    }

    /// Screen-space box of the field as last laid out.
    pub fn bounds(&self) -> Option<FlowRect> {
        self.bounds
    }

    /// A slice of the shown text and the range it really covers.
    pub fn text_for_range(&self, range: Range<usize>) -> (String, Range<usize>) {
        self.input.text_for_range(range)
    }

    /// Abandon any running composition, restoring the original text and selection.
    pub fn cancel_preedit(&mut self) {
        self.input.cancel_preedit();
    }

    /// Put `text` in place of a running composition, else of `range`, else of the
    /// selection, and leave the caret behind it.
    pub fn replace(&mut self, range: Option<Range<usize>>, text: &str) {
        let _ = self.input.replace(range, text);
    }

    /// Show `text` as a composition over `range` (the selection when absent).
    pub fn mark(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
    ) {
        self.input.mark(range, text, selected);
    }

    /// Commit a running composition as it stands.
    pub fn unmark(&mut self) {
        let _ = self.input.unmark();
    }

    /// Commit any running IME composition into the field and return the final text.
    pub fn into_committed_text(self) -> String {
        self.input.into_committed_text()
    }

    /// Select `range` of the text; a running composition is abandoned.
    pub fn select(&mut self, range: Range<usize>) {
        self.input.select(range);
    }

    pub fn selected_text(&self) -> &str {
        self.input.selected_text()
    }

    /// An editing key of the field: caret movement (with `Shift` extending the
    /// selection), deletion by character or word, and select-all. Returns whether
    /// the key was one.
    pub fn key(&mut self, key: &str, modifiers: &ui::Modifiers, secondary: bool) -> bool {
        self.input
            .key_with_modifiers(key, modifiers, secondary)
            .is_some()
    }
}

/// Normalize a typed URL (prepending `https://` when it names no scheme) and
/// validate it against the shared clipboard URL scheme allowlist. Returns an
/// empty string when the input is empty or uses a disallowed scheme.
pub fn normalize_url(input: &str) -> String {
    let url = input.trim();
    if url.is_empty() {
        return String::new();
    }
    if url.starts_with('/') {
        return url.to_string();
    }
    let decoded = crate::clipboard::sanitize::decode_html_entities(url);
    let compact: String = decoded.chars().filter(|c| !c.is_whitespace()).collect();
    let has_scheme = compact.contains("://")
        || compact.starts_with('#')
        || compact.split_once(':').is_some_and(|(scheme, rest)| {
            !scheme.is_empty()
                && !scheme.contains('.')
                && scheme
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic())
                && scheme
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-'))
                && !rest.chars().next().is_some_and(|c| c.is_ascii_digit())
        });
    let candidate = if has_scheme {
        url.to_string()
    } else {
        format!("https://{url}")
    };
    crate::clipboard::sanitize::sanitize_url(&candidate).unwrap_or_default()
}
