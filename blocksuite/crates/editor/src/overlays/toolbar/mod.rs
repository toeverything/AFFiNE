mod selection;

pub use selection::{SelectionFormat, SelectionLinkSpans, link_spans_in_range};

use std::ops::Range;

use blocksuite_playground_doc::read::{RichText, TextAlign as BlockAlign};
use y_octo::{Any, TextDeltaOp, TextInsert};

use crate::block_flow::FlowRect;

use super::*;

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

    pub fn label(self) -> &'static str {
        match self {
            Self::TurnInto => "Turn into",
            Self::Align => "Align",
            Self::Bold => "Bold",
            Self::Italic => "Italic",
            Self::Underline => "Underline",
            Self::Strike => "Strikethrough",
            Self::Code => "Inline Code",
            Self::InlineEquation => "Inline Equation",
            Self::Highlight => "Highlight",
            Self::Link => "Link",
            Self::CreateTable => "Create Table",
            Self::AlignLeft => "Align Left",
            Self::AlignCenter => "Align Center",
            Self::AlignRight => "Align Right",
            Self::CreateLinkedDoc => "Create Linked Doc",
            Self::More => "More",
        }
    }

    pub(super) fn icon(self) -> Option<&'static str> {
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
    pub(super) fn mark_key(self) -> Option<&'static str> {
        match self {
            Self::Bold => Some("bold"),
            Self::Italic => Some("italic"),
            Self::Underline => Some("underline"),
            Self::Strike => Some("strike"),
            Self::Code => Some("code"),
            _ => None,
        }
    }

    pub(super) fn align(self) -> Option<BlockAlign> {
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
    pub(super) fn has(&self, key: &str) -> bool {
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

pub(super) use crate::inline_input::{Utf16ImeBuffer, utf16_to_byte};

/// URL / single-line field attached to the formatting toolbar or equation editor.
/// Delegates all UTF-16 and IME editing state to the shared [`Utf16ImeBuffer`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkBar {
    pub input: Utf16ImeBuffer,
    /// Screen-space box of the field as last laid out.
    pub(super) bounds: Option<FlowRect>,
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

#[derive(Clone, Debug, PartialEq)]
pub(super) struct FormatToolbar {
    /// What the selection last reported; kept while the toolbar fades out.
    pub(super) selection: SelectionFormat,
    pub(super) link: Option<LinkBar>,
    /// Optional display-text field paired with `link` for dual-field `Text` + `Link` editing.
    pub(super) link_text: Option<LinkBar>,
    /// Original display text when `link_text` was opened, to skip no-op text replacement.
    pub(super) link_initial_text: Option<String>,
    /// Which field (`Text` vs `Url`) currently owns keyboard/IME input.
    pub(super) active_link_field: LinkEditField,
    /// Original URL when `link` was opened on text carrying a uniform link, so `apply_link`
    /// preserves concurrent collaborator link edits outside sub-ranges still matching it.
    pub(super) link_expected_prev_url: Option<String>,
    /// The table cell's link spans when the field opened.
    link_expected_prev_spans: Option<SelectionLinkSpans>,
    /// Block ID when `link` was opened explicitly on a non-toolbar block (e.g. `prop:title`).
    pub(super) standalone_link_block_id: Option<String>,
    pub(super) submenu: Option<ToolbarSubmenu>,
    pub(super) presence: Presence,
    /// Screen-space box of the toolbar as last laid out.
    pub(super) rect: Option<FlowRect>,
    /// Screen-space box of the active dropdown submenu as last laid out.
    pub(super) submenu_rect: Option<FlowRect>,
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

impl Overlays {
    pub(super) fn open_toolbar(&self) -> Option<&FormatToolbar> {
        self.toolbar
            .as_ref()
            .filter(|toolbar| !toolbar.presence.closing)
    }

    pub(super) fn open_toolbar_mut(&mut self) -> Option<&mut FormatToolbar> {
        self.toolbar
            .as_mut()
            .filter(|toolbar| !toolbar.presence.closing)
    }

    /// Close any open toolbar dropdown submenu (`Turn into` or `Highlight`).
    pub fn close_toolbar_submenu(&mut self) -> bool {
        if let Some(toolbar) = self.toolbar.as_mut()
            && toolbar.submenu.take().is_some()
        {
            toolbar.submenu_rect = None;
            return true;
        }
        false
    }

    /// Active dropdown submenu of the formatting toolbar, if any.
    pub fn toolbar_submenu(&self) -> Option<ToolbarSubmenu> {
        self.open_toolbar()?.submenu
    }

    /// Close the toolbar's link field without applying it.
    pub fn close_link_field(&mut self) {
        if let Some(toolbar) = self.toolbar.as_mut() {
            toolbar.link = None;
            toolbar.link_text = None;
            toolbar.link_initial_text = None;
            toolbar.active_link_field = LinkEditField::Url;
            toolbar.link_expected_prev_url = None;
            toolbar.link_expected_prev_spans = None;
            toolbar.standalone_link_block_id = None;
            toolbar.submenu = None;
            toolbar.submenu_rect = None;
        }
    }

    /// Switch keyboard/IME focus between the `Text` and `Url` fields of the open dual-field LinkBar.
    pub fn focus_link_field(&mut self, field: LinkEditField) -> bool {
        let Some(toolbar) = self.open_toolbar_mut() else {
            return false;
        };
        if toolbar.link.is_none() {
            return false;
        }
        let target = if field == LinkEditField::Text && toolbar.link_text.is_some() {
            LinkEditField::Text
        } else {
            LinkEditField::Url
        };
        if toolbar.active_link_field != target {
            toolbar.active_link_field = target;
            true
        } else {
            false
        }
    }

    /// Block ID of a standalone `LinkBar` opened on a non-toolbar block (such as `prop:title`).
    pub fn standalone_link_block_id(&self) -> Option<&str> {
        let toolbar = self.open_toolbar()?;
        toolbar.link.as_ref()?;
        toolbar.standalone_link_block_id.as_deref()
    }

    /// Open the inline link field, optionally bound to a standalone block (e.g. `prop:title`).
    pub fn open_link_field_for_block(
        &mut self,
        selection: &SelectionFormat,
        standalone_block_id: Option<String>,
        now_ms: f64,
    ) {
        self.open_link_field(selection, now_ms);
        if let Some(toolbar) = self.toolbar.as_mut() {
            toolbar.standalone_link_block_id = standalone_block_id;
        }
    }

    /// Open the formatting toolbar (if needed) and focus its inline link field.
    pub fn open_link_field(&mut self, selection: &SelectionFormat, now_ms: f64) {
        self.close_slash(now_ms);
        let init_url = selection.marks.link.clone().unwrap_or_default();
        let expected_prev = (!init_url.is_empty()).then(|| init_url.clone());
        let init_text = selection.selected_text.as_ref().map(|s| s.to_string());
        let link_text_bar = init_text.clone().map(LinkBar::new);
        match self.toolbar.as_mut() {
            Some(toolbar) => {
                toolbar.selection = selection.clone();
                toolbar.presence = toolbar.presence.reopened(now_ms);
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                if toolbar.link.is_none() {
                    toolbar.link = Some(LinkBar::new(init_url));
                    toolbar.link_text = link_text_bar;
                    toolbar.link_initial_text = init_text;
                    toolbar.active_link_field = LinkEditField::Url;
                    toolbar.link_expected_prev_url = expected_prev;
                    toolbar.link_expected_prev_spans = selection.link_spans.clone();
                    toolbar.standalone_link_block_id = None;
                }
            }
            None => {
                self.toolbar = Some(FormatToolbar {
                    selection: selection.clone(),
                    link: Some(LinkBar::new(init_url)),
                    link_text: link_text_bar,
                    link_initial_text: init_text,
                    active_link_field: LinkEditField::Url,
                    link_expected_prev_url: expected_prev,
                    link_expected_prev_spans: selection.link_spans.clone(),
                    standalone_link_block_id: None,
                    submenu: None,
                    presence: Presence::opening(now_ms),
                    rect: None,
                    submenu_rect: None,
                });
            }
        }
    }

    /// Put pasted text into the link field, over its selection. Returns whether the
    /// field is open.
    pub fn link_insert(&mut self, text: &str) -> bool {
        match self.active_text_field_mut() {
            Some(field) => {
                field.replace(None, text);
                true
            }
            None => false,
        }
    }

    /// Bring the toolbar in line with the editor's selection: open over a finished,
    /// formattable selection while no slash menu or mobile `KeyboardToolbar` is up
    /// (unless the inline link input field is actively open), closed otherwise.
    pub(super) fn sync_toolbar(&mut self, selection: Option<&SelectionFormat>, now_ms: f64) {
        let suppress_for_mobile = self.keyboard_toolbar.visible && self.link_field().is_none();
        let wanted = selection.filter(|_| self.slash_menu().is_none() && !suppress_for_mobile);
        match (wanted, self.toolbar.as_mut()) {
            (Some(selection), Some(toolbar)) => {
                toolbar.selection = selection.clone();
                toolbar.presence = toolbar.presence.reopened(now_ms);
            }
            (Some(selection), None) => {
                self.toolbar = Some(FormatToolbar {
                    selection: selection.clone(),
                    link: None,
                    link_text: None,
                    link_initial_text: None,
                    active_link_field: LinkEditField::Url,
                    link_expected_prev_url: None,
                    link_expected_prev_spans: None,
                    standalone_link_block_id: None,
                    submenu: None,
                    presence: Presence::opening(now_ms),
                    rect: None,
                    submenu_rect: None,
                });
            }
            (None, Some(toolbar)) => {
                toolbar.link = None;
                toolbar.link_text = None;
                toolbar.link_initial_text = None;
                toolbar.active_link_field = LinkEditField::Url;
                toolbar.link_expected_prev_url = None;
                toolbar.link_expected_prev_spans = None;
                toolbar.standalone_link_block_id = None;
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                toolbar.presence.close(now_ms);
            }
            (None, None) => {}
        }
    }

    pub(super) fn format(&mut self, action: FormatAction, effects: &mut OverlayEffects) {
        let Some(toolbar) = self.open_toolbar_mut() else {
            return;
        };
        effects.redraw = true;
        match action {
            FormatAction::TurnInto
            | FormatAction::Align
            | FormatAction::Highlight
            | FormatAction::More => {
                toolbar.link = None;
                toolbar.link_text = None;
                toolbar.link_initial_text = None;
                toolbar.link_expected_prev_url = None;
                toolbar.link_expected_prev_spans = None;
                toolbar.standalone_link_block_id = None;
                let target = match action {
                    FormatAction::TurnInto => ToolbarSubmenu::TurnInto,
                    FormatAction::Align => ToolbarSubmenu::Align,
                    FormatAction::Highlight => ToolbarSubmenu::Highlight,
                    _ => ToolbarSubmenu::More,
                };
                toolbar.submenu = (toolbar.submenu != Some(target)).then_some(target);
            }
            FormatAction::CreateTable if toolbar.selection.can_create_table => {
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                self.hovered_tooltip = None;
                effects.edits.push(DocEdit::CreateTableFromSelection);
            }
            FormatAction::CreateTable => {}
            FormatAction::InlineEquation => {
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                effects.edits.push(DocEdit::InlineEquationFromSelection);
            }
            FormatAction::CreateLinkedDoc => {
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                effects.edits.push(DocEdit::CreateLinkedDocFromSelection);
            }
            FormatAction::Link => {
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                toolbar.standalone_link_block_id = None;
                match toolbar.link {
                    Some(_) => {
                        toolbar.link = None;
                        toolbar.link_text = None;
                        toolbar.link_initial_text = None;
                        toolbar.active_link_field = LinkEditField::Url;
                        toolbar.link_expected_prev_url = None;
                        toolbar.link_expected_prev_spans = None;
                    }
                    None => {
                        let init_url = toolbar.selection.marks.link.clone().unwrap_or_default();
                        let init_text = toolbar
                            .selection
                            .selected_text
                            .as_ref()
                            .map(|s| s.to_string());
                        toolbar.link_expected_prev_url =
                            (!init_url.is_empty()).then(|| init_url.clone());
                        toolbar.link_expected_prev_spans = toolbar.selection.link_spans.clone();
                        toolbar.link = Some(LinkBar::new(init_url));
                        toolbar.link_text = init_text.clone().map(LinkBar::new);
                        toolbar.link_initial_text = init_text;
                        toolbar.active_link_field = LinkEditField::Url;
                    }
                }
            }
            _ => {
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                if let Some(align) = action.align() {
                    effects.edits.push(DocEdit::Align(align));
                } else if let Some(key) = action.mark_key() {
                    effects.edits.push(DocEdit::Mark(key));
                }
            }
        }
    }

    /// Write the link field to the selection (or clear the selection's link) and close the
    /// field. Rejects empty or invalid URLs when applying so the field stays open for correction.
    pub(super) fn apply_link(&mut self, remove: bool, effects: &mut OverlayEffects) {
        let Some(toolbar) = self.open_toolbar_mut() else {
            return;
        };
        if !remove {
            let Some(link) = toolbar.link.as_ref() else {
                return;
            };
            if normalize_url(&link.text()).is_empty() {
                return;
            }
        }
        let Some(link) = toolbar.link.take() else {
            return;
        };
        let link_text = toolbar.link_text.take();
        let initial_text = toolbar.link_initial_text.take();
        toolbar.active_link_field = LinkEditField::Url;
        let expected_prev_url = toolbar.link_expected_prev_url.take();
        let expected_prev_links = toolbar.link_expected_prev_spans.take();
        let standalone = toolbar.standalone_link_block_id.take().is_some();
        effects.redraw = true;
        let url = normalize_url(&link.into_committed_text());
        let display_text = link_text.and_then(|bar| {
            let committed = bar.into_committed_text();
            (!committed.is_empty() && initial_text.as_deref() != Some(committed.as_str()))
                .then_some(committed)
        });
        if standalone {
            self.toolbar = None;
        }
        if remove {
            effects.edits.push(DocEdit::Link {
                url: None,
                expected_prev_url,
                expected_prev_text: initial_text.filter(|_| expected_prev_links.is_some()),
                expected_prev_links,
                display_text: None,
            });
        } else if !url.is_empty() {
            effects.edits.push(DocEdit::Link {
                url: Some(url),
                expected_prev_url,
                expected_prev_text: initial_text,
                expected_prev_links,
                display_text,
            });
        }
    }
}
