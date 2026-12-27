mod selection;
mod types;
mod url;

pub use selection::{SelectedBlockText, SelectionFormat, SelectionLinkSpans, link_spans_in_range};
pub use types::{
    ActiveSelection, FormatAction, FormatMoreAction, LinkBar, LinkEditField, MarkState,
    ToolbarSubmenu, marks_in_range, normalize_url,
};
pub use url::{database_link_url, normalize_link_url};

use blocksuite_playground_doc::read::TextAlign as BlockAlign;

use crate::block_flow::FlowRect;

use ui::{Motion, MotionCurve};

use super::{DocEdit, OverlayEffects, Overlays, Presence, SelectionFormatKind};

pub(super) use crate::inline_input::utf16_to_byte;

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
    /// The Page text under the new-link field when it opened.
    link_expected_page_text: Option<Vec<SelectedBlockText>>,
    /// Block ID when `link` was opened explicitly on a non-toolbar block (e.g. `prop:title`).
    pub(super) standalone_link_block_id: Option<String>,
    /// Fade-in of the new-link popover, set when `link` opens on text without a link.
    pub(super) link_create_fade: Option<Motion>,
    pub(super) submenu: Option<ToolbarSubmenu>,
    /// Scroll offset of the active `Turn into` / `Align` submenu when taller than the available side.
    pub(super) submenu_scroll: f32,
    pub(super) presence: Presence,
    /// Screen-space box of the toolbar as last laid out.
    pub(super) rect: Option<FlowRect>,
    /// Screen-space box of the active dropdown submenu as last laid out.
    pub(super) submenu_rect: Option<FlowRect>,
}

/// BlockSuite `LinkPopup` fades in over 200 ms with CSS `ease` (`affine-popover-fade-in`).
pub(super) const LINK_CREATE_FADE_MS: f64 = 200.0;
const CSS_EASE: MotionCurve = MotionCurve::CubicBezier {
    x1: 0.25,
    y1: 0.1,
    x2: 0.25,
    y2: 1.0,
};

impl FormatToolbar {
    fn closed(selection: SelectionFormat, now_ms: f64) -> Self {
        Self {
            selection,
            link: None,
            link_text: None,
            link_initial_text: None,
            active_link_field: LinkEditField::Url,
            link_expected_prev_url: None,
            link_expected_prev_spans: None,
            link_expected_page_text: None,
            standalone_link_block_id: None,
            link_create_fade: None,
            submenu: None,
            submenu_scroll: 0.0,
            presence: Presence::opening(now_ms),
            rect: None,
            submenu_rect: None,
        }
    }

    /// Whether the link field is BlockSuite's `create` template: one link input over text
    /// without a link. Text with a link gets the `edit` template, with `Text` and `Link`.
    pub(super) fn creating_link(&self) -> bool {
        self.link.is_some() && self.link_expected_prev_url.is_none()
    }

    /// Open the link field on the selection: the `edit` template over a link, else `create`.
    fn open_link_fields(&mut self, now_ms: f64) {
        let init_url = self.selection.marks.link.clone().unwrap_or_default();
        let creating = init_url.is_empty();
        let init_text = self.selection.selected_text.as_ref().map(|s| s.to_string());
        self.link_expected_prev_url = (!creating).then(|| init_url.clone());
        self.link_expected_prev_spans = self.selection.link_spans.clone();
        self.link_expected_page_text = self.selection.page_text.clone().filter(|_| creating);
        self.link = Some(LinkBar::new(init_url));
        self.link_text = init_text.clone().filter(|_| !creating).map(LinkBar::new);
        self.link_initial_text = init_text;
        self.active_link_field = LinkEditField::Url;
        self.link_create_fade =
            creating.then(|| Motion::new(0.0, 1.0, CSS_EASE, now_ms, LINK_CREATE_FADE_MS));
    }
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

    /// Close any open toolbar dropdown submenu (`Turn into`, `Align`, `Highlight`, or `More`).
    pub fn close_toolbar_submenu(&mut self) -> bool {
        if let Some(toolbar) = self.toolbar.as_mut()
            && toolbar.submenu.take().is_some()
        {
            toolbar.submenu_rect = None;
            toolbar.submenu_scroll = 0.0;
            return true;
        }
        false
    }

    /// Active dropdown submenu of the formatting toolbar, if any.
    pub fn toolbar_submenu(&self) -> Option<ToolbarSubmenu> {
        self.open_toolbar()?.submenu
    }

    /// Close the toolbar's link field without applying it. Returns whether one was open.
    pub fn close_link_field(&mut self) -> bool {
        let Some(toolbar) = self.toolbar.as_mut() else {
            return false;
        };
        let was_open = toolbar.link.is_some();
        toolbar.link = None;
        toolbar.link_text = None;
        toolbar.link_initial_text = None;
        toolbar.active_link_field = LinkEditField::Url;
        toolbar.link_expected_prev_url = None;
        toolbar.link_expected_prev_spans = None;
        toolbar.link_expected_page_text = None;
        toolbar.standalone_link_block_id = None;
        toolbar.submenu = None;
        toolbar.submenu_rect = None;
        toolbar.submenu_scroll = 0.0;
        was_open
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
            let previous = match toolbar.active_link_field {
                LinkEditField::Text => toolbar.link_text.as_mut(),
                LinkEditField::Url => toolbar.link.as_mut(),
            };
            if let Some(previous) = previous {
                previous.unmark();
            }
            toolbar.active_link_field = target;
            true
        } else {
            false
        }
    }

    pub(super) fn place_link_caret(
        &mut self,
        field: LinkEditField,
        offset: usize,
        extend: bool,
    ) -> bool {
        let Some(toolbar) = self.open_toolbar_mut() else {
            return false;
        };
        let input = match field {
            LinkEditField::Text => toolbar.link_text.as_mut(),
            LinkEditField::Url => toolbar.link.as_mut(),
        };
        if let Some(input) = input.filter(|input| !input.composing()) {
            let text = input.url();
            let offset = text[..utf16_to_byte(text, offset)].encode_utf16().count();
            input.input.move_caret(offset, extend);
            return true;
        }
        false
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
        self.hovered_tooltip = None;
        match self.toolbar.as_mut() {
            Some(toolbar) => {
                toolbar.selection = selection.clone();
                toolbar.presence = toolbar.presence.reopened(now_ms);
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                toolbar.submenu_scroll = 0.0;
                if toolbar.link.is_none() {
                    toolbar.open_link_fields(now_ms);
                    toolbar.standalone_link_block_id = None;
                }
            }
            None => {
                let mut toolbar = FormatToolbar::closed(selection.clone(), now_ms);
                toolbar.open_link_fields(now_ms);
                self.toolbar = Some(toolbar);
            }
        }
    }

    /// Close the new-link popover as BlockSuite closes its `LinkPopup`: at once, and with the
    /// formatting toolbar that it replaced. Returns whether one was open.
    pub fn dismiss_link_create(&mut self) -> bool {
        let open = self
            .open_toolbar()
            .is_some_and(FormatToolbar::creating_link);
        if open {
            self.toolbar = None;
        }
        open
    }

    /// Dismiss the create-link popover or edit-link bar on an outside press, clearing the
    /// selection as BlockSuite `link-popup.ts:247-251` does.
    pub(super) fn dismiss_link_popover(
        &mut self,
        create: bool,
        effects: &mut super::OverlayEffects,
    ) {
        let closed = if create {
            self.dismiss_link_create()
        } else {
            self.close_link_field()
        };
        if closed {
            effects.clear_selection = true;
            effects.redraw = true;
        }
    }

    /// Whether the new-link popover still fades in.
    pub(super) fn link_create_in_flight(&self, now_ms: f64) -> bool {
        self.open_toolbar().is_some_and(|toolbar| {
            toolbar.creating_link()
                && toolbar
                    .link_create_fade
                    .is_some_and(|fade| !fade.is_finished(now_ms))
        })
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
                self.toolbar = Some(FormatToolbar::closed(selection.clone(), now_ms));
            }
            (None, Some(toolbar)) => {
                toolbar.link = None;
                toolbar.link_text = None;
                toolbar.link_initial_text = None;
                toolbar.active_link_field = LinkEditField::Url;
                toolbar.link_expected_prev_url = None;
                toolbar.link_expected_prev_spans = None;
                toolbar.link_expected_page_text = None;
                toolbar.standalone_link_block_id = None;
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                toolbar.submenu_scroll = 0.0;
                toolbar.presence.close(now_ms);
            }
            (None, None) => {}
        }
    }

    pub(super) fn format(
        &mut self,
        action: FormatAction,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        if self.open_toolbar().is_none() {
            return;
        }
        self.hovered_tooltip = None;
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
                toolbar.link_expected_page_text = None;
                toolbar.standalone_link_block_id = None;
                let target = match action {
                    FormatAction::TurnInto => ToolbarSubmenu::TurnInto,
                    FormatAction::Align => ToolbarSubmenu::Align,
                    FormatAction::Highlight => ToolbarSubmenu::Highlight,
                    _ => ToolbarSubmenu::More,
                };
                let next = (toolbar.submenu != Some(target)).then_some(target);
                if toolbar.submenu != next {
                    toolbar.submenu_scroll = 0.0;
                }
                toolbar.submenu = next;
            }
            FormatAction::CreateTable if toolbar.selection.can_create_table => {
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                toolbar.submenu_scroll = 0.0;
                effects.edits.push(DocEdit::CreateTableFromSelection);
            }
            FormatAction::CreateTable => {}
            FormatAction::InlineEquation => {
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                toolbar.submenu_scroll = 0.0;
                effects.edits.push(DocEdit::InlineEquationFromSelection);
            }
            FormatAction::CreateLinkedDoc => {
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                toolbar.submenu_scroll = 0.0;
                effects.edits.push(DocEdit::CreateLinkedDocFromSelection);
            }
            FormatAction::Link => {
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                toolbar.submenu_scroll = 0.0;
                toolbar.standalone_link_block_id = None;
                match toolbar.link {
                    Some(_) => {
                        toolbar.link = None;
                        toolbar.link_text = None;
                        toolbar.link_initial_text = None;
                        toolbar.active_link_field = LinkEditField::Url;
                        toolbar.link_expected_prev_url = None;
                        toolbar.link_expected_prev_spans = None;
                        toolbar.link_expected_page_text = None;
                    }
                    None => toolbar.open_link_fields(now_ms),
                }
            }
            _ => {
                toolbar.submenu = None;
                toolbar.submenu_rect = None;
                toolbar.submenu_scroll = 0.0;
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
            if normalize_link_url(&link.text()).is_none() {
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
        let expected_page_text = toolbar.link_expected_page_text.take();
        let standalone = toolbar.standalone_link_block_id.take().is_some();
        effects.redraw = true;
        let url = (!remove)
            .then(|| normalize_link_url(&link.into_committed_text()))
            .flatten();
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
                expected_page_text: None,
                display_text: None,
            });
        } else if let Some(url) = url {
            effects.edits.push(DocEdit::Link {
                url: Some(url),
                expected_prev_url,
                expected_prev_text: initial_text,
                expected_prev_links,
                expected_page_text,
                display_text,
            });
        }
    }
}
