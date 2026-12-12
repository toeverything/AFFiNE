mod selection;
mod types;

pub use selection::{SelectionFormat, SelectionLinkSpans, link_spans_in_range};
pub use types::{
    ActiveSelection, FormatAction, FormatMoreAction, LinkBar, LinkEditField, MarkState,
    ToolbarSubmenu, marks_in_range, normalize_url,
};

use blocksuite_playground_doc::read::TextAlign as BlockAlign;

use crate::block_flow::FlowRect;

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
    /// Block ID when `link` was opened explicitly on a non-toolbar block (e.g. `prop:title`).
    pub(super) standalone_link_block_id: Option<String>,
    pub(super) submenu: Option<ToolbarSubmenu>,
    pub(super) presence: Presence,
    /// Screen-space box of the toolbar as last laid out.
    pub(super) rect: Option<FlowRect>,
    /// Screen-space box of the active dropdown submenu as last laid out.
    pub(super) submenu_rect: Option<FlowRect>,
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
