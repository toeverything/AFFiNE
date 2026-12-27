use ui::Keystroke;

use super::*;

mod handle;

impl Overlays {
    /// Scroll the rows of an `Open ▾` menu that a short window clips by a wheel `delta`.
    pub fn scroll_open_doc_menu(&mut self, delta: f32) -> bool {
        let menu = self.open_doc_menu.get_mut();
        let previous = menu.menu_scroll;
        menu.menu_scroll = (previous - delta).clamp(0.0, menu.menu_max_scroll);
        previous != menu.menu_scroll
    }

    pub(super) fn open_slash_mut(&mut self) -> Option<&mut SlashMenu> {
        self.slash.as_mut().filter(|menu| !menu.presence.closing)
    }

    /// Dismiss the slash menu. Returns whether one was open.
    pub fn close_slash(&mut self, now_ms: f64) -> bool {
        match self.open_slash_mut() {
            Some(menu) => {
                menu.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    /// Whether a link or reference popup is open or still fading out. A popup that fades out
    /// opens again when the pointer comes back over it or its hover bridge.
    pub fn has_live_or_closing_link_popup(&self, now_ms: f64) -> bool {
        self.link_popup
            .as_ref()
            .is_some_and(|popup| !popup.presence.gone(now_ms))
    }

    /// The primary button went down on the page: the slash menu, linked-doc menu, the link
    /// field, context menu, and a block drag end.
    pub fn pointer_pressed(&mut self, now_ms: f64) {
        self.close_slash(now_ms);
        self.close_linked_doc(now_ms);
        self.close_linked_doc_date_picker(now_ms);
        self.close_link_popup(now_ms);
        self.close_context_menu(now_ms);
        self.close_link_field();
        self.close_equation_editor_at(now_ms);
        self.close_bookmark_prompt_at(now_ms);
        self.close_code_lang_picker(now_ms);
        self.close_code_more_menu(now_ms);
        self.callout_icon_picker_block = None;
        self.close_block_submenu();
        self.hovered_tooltip = None;
        self.drag = None;
        self.drop_indicator_motion = None;
        self.marquee = None;
    }

    pub(super) fn open_slash(
        &mut self,
        block_id: String,
        utf16_offset: usize,
        in_document: bool,
        now_ms: f64,
    ) {
        let presence = match self.slash.take() {
            Some(menu) => menu.presence.reopened(now_ms),
            None => Presence::opening(now_ms),
        };
        self.slash = Some(SlashMenu {
            block_id,
            utf16_offset,
            query: String::new(),
            selected: 0,
            submenu_open: false,
            submenu_selected: 0,
            query_in_document: in_document,
            context: SlashContext::default(),
            hover_since_ms: now_ms,
            scroll: 0.0,
            reveal_selected: true,
            presence,
            rect: None,
            submenu_rect: None,
            preview_rect: None,
        });
    }

    /// Open the slash menu at a `/` the editor just typed into a block; the text after it
    /// is the filter.
    pub fn open_typed_slash(&mut self, block_id: String, slash_offset: usize, now_ms: f64) {
        self.open_slash(block_id, slash_offset, true, now_ms);
    }

    /// The `/` of the open menu now sits at `slash_offset` of its block, with `query` typed
    /// after it.
    pub fn set_typed_slash(&mut self, slash_offset: usize, query: String) {
        if let Some(menu) = self.open_slash_mut() {
            menu.utf16_offset = slash_offset;
        }
        self.set_slash_query(query, true);
    }

    /// Update the container context (`disableWhen` flags) of an open slash menu.
    pub fn set_slash_context(&mut self, context: SlashContext) {
        if let Some(menu) = self.open_slash_mut() {
            menu.context = context;
        }
    }

    /// Replace the open menu's filter.
    pub fn set_slash_query(&mut self, query: String, in_document: bool) -> bool {
        match self.open_slash_mut() {
            Some(menu) => {
                if menu.query != query || menu.query_in_document != in_document {
                    menu.query = query;
                    menu.query_in_document = in_document;
                    menu.selected = 0;
                    menu.submenu_open = false;
                    menu.submenu_selected = 0;
                    menu.reveal_selected = true;
                }
                true
            }
            None => false,
        }
    }

    /// A key went down in the editor. The link field, while open, takes every key but the
    /// ones that type text, which reach it through the input handler; the slash menu takes
    /// its navigation keys, and the filter keys as well when the filter is its own rather
    /// than text in the document. `secondary` is the platform's command modifier.
    pub fn key_down(
        &mut self,
        keystroke: &Keystroke,
        secondary: bool,
        now_ms: f64,
    ) -> OverlayEffects {
        let mut effects = OverlayEffects::default();
        let key = keystroke.key.as_str();
        let shift = keystroke.modifiers.shift;

        if key == "escape" {
            let cancelled_drag = self.drag.take().is_some();
            let cancelled_marquee = self.marquee.take();
            if cancelled_drag || cancelled_marquee.is_some() {
                self.drop_indicator_motion = None;
                if cancelled_marquee.is_some_and(|m| m.active) {
                    effects.set_block_selection = Some(Vec::new());
                }
                effects.handled = true;
                effects.redraw = true;
                return effects;
            }
        }

        if let Some((close, action)) = self
            .context_menu
            .as_mut()
            .and_then(|menu| menu.handle_key(key))
        {
            if close {
                self.close_context_menu(now_ms);
            }
            effects.context_menu_action = action;
            effects.handled = true;
            effects.redraw = true;
            return effects;
        }

        if self.image_lightbox().is_some() {
            match key {
                "escape" => effects.redraw = self.close_image_lightbox(now_ms),
                "+" | "=" => effects.redraw = self.set_image_lightbox_zoom(0.25),
                "-" | "_" => effects.redraw = self.set_image_lightbox_zoom(-0.25),
                "0" => effects.redraw = self.set_image_lightbox_zoom(0.0),
                "left" => effects.redraw = self.step_image_lightbox(false, now_ms),
                "right" => effects.redraw = self.step_image_lightbox(true, now_ms),
                _ => {}
            }
            effects.handled = true;
            return effects;
        }
        if key == "escape"
            && (self.close_linked_doc_date_picker(now_ms)
                || self.close_callout_icon_picker()
                || self.close_code_more_menu(now_ms))
        {
            effects.handled = true;
            effects.redraw = true;
            return effects;
        }
        if self.code_lang_picker().is_some()
            && self.handle_code_lang_picker_key(key, now_ms, &mut effects)
        {
            return effects;
        }
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum ActiveFieldKind {
            Equation,
            Bookmark,
            CodeLang,
            Link,
        }
        let active_kind = if self.equation_editor().is_some() {
            Some(ActiveFieldKind::Equation)
        } else if self.bookmark_prompt().is_some() {
            Some(ActiveFieldKind::Bookmark)
        } else if self.code_lang_picker().is_some() {
            Some(ActiveFieldKind::CodeLang)
        } else if self.link_field().is_some() {
            Some(ActiveFieldKind::Link)
        } else {
            None
        };
        if let Some(field_kind) = active_kind {
            if self.active_text_field().is_some_and(LinkBar::composing) {
                if key == "escape"
                    && let Some(field) = self.active_text_field_mut()
                {
                    field.mark(None, "", None);
                    effects.handled = true;
                    effects.redraw = true;
                }
                return effects;
            }
            effects.handled = true;
            effects.redraw = true;
            match key {
                "tab" if !secondary && self.toggle_card_alias_field() => {}
                "enter" => match field_kind {
                    ActiveFieldKind::Equation => {
                        if shift {
                            if let Some(field) = self.active_text_field_mut() {
                                field.replace(None, "\n");
                            }
                        } else {
                            self.apply_equation(now_ms, &mut effects);
                        }
                    }
                    ActiveFieldKind::Bookmark => {
                        if self.card_alias_prompt().is_some() {
                            if shift {
                                if self.card_alias_prompt().is_some_and(|(_, edit)| {
                                    edit.focus == super::CardAliasField::Description
                                }) && let Some(field) = self.active_text_field_mut()
                                {
                                    field.replace(None, "\n");
                                }
                            } else {
                                self.apply_bookmark(now_ms, &mut effects);
                            }
                        } else {
                            self.apply_bookmark(now_ms, &mut effects);
                        }
                    }
                    ActiveFieldKind::CodeLang => {}
                    ActiveFieldKind::Link => self.apply_link(false, &mut effects),
                },
                "tab" if field_kind == ActiveFieldKind::Link && !secondary => {
                    let next = if self
                        .open_toolbar()
                        .is_some_and(|t| t.active_link_field == LinkEditField::Text)
                    {
                        LinkEditField::Url
                    } else {
                        LinkEditField::Text
                    };
                    self.focus_link_field(next);
                }
                "up" | "down"
                    if !secondary && self.move_active_multiline_vertical(key == "down", shift) => {}
                "escape" => match field_kind {
                    ActiveFieldKind::Equation => {
                        let _ = self.close_equation_editor_at(now_ms);
                        effects.restore_editor_focus = true;
                    }
                    ActiveFieldKind::Bookmark => {
                        let _ = self.close_bookmark_prompt_at(now_ms);
                    }
                    ActiveFieldKind::CodeLang => {
                        let _ = self.close_code_lang_picker(now_ms);
                    }
                    // BlockSuite's `LinkPopup` clears the selection on `Escape`.
                    ActiveFieldKind::Link => {
                        if self.dismiss_link_create() {
                            effects.clear_selection = true;
                        } else {
                            self.close_link_field();
                        }
                    }
                },
                "v" if secondary => effects.paste = true,
                "c" if secondary => {
                    if let Some(field) = self.active_text_field()
                        && !field.input.selection.is_empty()
                    {
                        effects.clipboard = Some(field.selected_text().to_string());
                    }
                }
                "x" if secondary => {
                    if let Some(field) = self.active_text_field_mut()
                        && !field.input.selection.is_empty()
                    {
                        effects.clipboard = Some(field.selected_text().to_string());
                        field.replace(None, "");
                    }
                }
                _ => {
                    let was_reveal = self
                        .card_alias_prompt()
                        .is_some_and(|(_, e)| e.reveal_caret);
                    if let Some(field) = self.active_text_field_mut()
                        && !field.key(key, &keystroke.modifiers, secondary)
                    {
                        self.set_card_alias_reveal_caret(was_reveal);
                        if typed_text(keystroke, secondary).is_some() {
                            effects.handled = false;
                            effects.redraw = false;
                        }
                    }
                }
            }
            return effects;
        }

        if key == "escape" && (self.close_toolbar_submenu() || self.close_block_submenu()) {
            effects.handled = true;
            effects.redraw = true;
            return effects;
        }

        if key == "escape" && self.close_link_popup(now_ms) {
            effects.handled = true;
            effects.redraw = true;
            return effects;
        }

        self.slash_key_down(keystroke, secondary, now_ms, &mut effects);
        if !effects.handled && self.hovered.is_some() && typed_text(keystroke, secondary).is_some()
        {
            self.hide_hover();
            self.surface_ref_hover.reset();
            effects.redraw = true;
        }
        effects
    }
}
