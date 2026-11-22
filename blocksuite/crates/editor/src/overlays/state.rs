use blocksuite_playground_doc::read::BlockContent;
use ui::Keystroke;

use super::*;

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

    /// Handle one event. `scene` is absent while no page is laid out; events that need the
    /// page are then dropped.
    pub fn handle(
        &mut self,
        event: OverlayEvent,
        scene: Option<&OverlayScene<'_>>,
        now_ms: f64,
    ) -> OverlayEffects {
        let mut effects = OverlayEffects::default();
        match event {
            OverlayEvent::PointerMoved { x, y, pressed } => {
                let Some(scene) = scene else {
                    return effects;
                };
                if let Some(redraw) = self.handle_hscroll_pointer_move(x, pressed) {
                    effects.redraw |= redraw;
                    if pressed {
                        return effects;
                    }
                }
                // The button was released where no release event reached the page.
                if !pressed && (self.drag.take().is_some() || self.marquee.take().is_some()) {
                    self.drop_indicator_motion = None;
                    effects.redraw = true;
                }
                if self.marquee.is_some() {
                    self.handle_marquee_move(scene, x, y, &mut effects);
                } else if let Some(drag) = self.drag.as_mut() {
                    if !drag.moved
                        && let Some((sx, sy)) = drag.start_screen
                        && (x - sx).hypot(y - sy) >= DRAG_START_THRESHOLD_PX
                    {
                        drag.moved = true;
                        effects.redraw = true;
                    }
                    if drag.moved {
                        drag.pointer_screen = Some((x, y));
                        let (world_x, world_y) = scene.screen_to_world(x, y);
                        let slot =
                            resolve_tree_drop_target(scene, &drag.dragged_ids, world_x, world_y);
                        let visible_slot = slot
                            .as_ref()
                            .filter(|s| {
                                !scene
                                    .snapshot
                                    .root
                                    .as_ref()
                                    .is_some_and(|root| s.is_noop_for(root, &drag.dragged_ids))
                            })
                            .cloned();
                        drag.slot = slot;
                        self.update_drop_indicator_motion(visible_slot.as_ref(), now_ms);
                        effects.redraw = true;
                    }
                } else {
                    // A pointer on an open popover does not reach the blocks under it.
                    let shielded = self.shields_point(x, y);
                    let hovered = if shielded {
                        self.hovered.clone()
                    } else {
                        hover_block(scene, x, y)
                    };
                    let (world_x, world_y) = scene.screen_to_world(x, y);
                    let hscroll_hovered = if shielded {
                        self.hscroll_hovered.clone()
                    } else {
                        self.resolve_hscroll_hovered(scene, world_x, world_y)
                    };
                    let handle_hot = !shielded
                        && !scene.page_readonly
                        && hovered
                            .as_deref()
                            .and_then(|block_id| scene.layout.block(block_id))
                            .and_then(|block| paint_page::drag_handle_hit_rect(scene, block))
                            .is_some_and(|handle| handle.contains(world_x, world_y));
                    if hovered != self.hovered
                        || hscroll_hovered != self.hscroll_hovered
                        || handle_hot != self.handle_hot
                    {
                        if hovered != self.hovered {
                            self.handle_stretch = None;
                            self.handle_hot = false;
                        }
                        self.hovered = hovered;
                        self.hscroll_hovered = hscroll_hovered;
                        self.set_handle_hot(handle_hot, now_ms);
                        effects.redraw = true;
                    }
                    if self.sync_hover_affordances(scene, x, y, now_ms)
                        | self.sync_surface_ref_hover(scene, x, y, now_ms)
                    {
                        effects.redraw = true;
                    }
                }
            }
            OverlayEvent::PointerUp => {
                if self.end_hscroll_drag() {
                    effects.redraw = true;
                }
                if self.marquee.take().is_some() {
                    effects.redraw = true;
                }
                if let Some(drag) = self.drag.take() {
                    self.drop_indicator_motion = None;
                    if !drag.moved && drag.start_screen.is_some() {
                        effects.select_block = Some(drag.block_id);
                    } else if let Some(slot) = drag.slot {
                        let noop = scene
                            .and_then(|s| s.snapshot.root.as_ref())
                            .is_some_and(|root| slot.is_noop_for(root, &drag.dragged_ids));
                        if !noop {
                            effects.edits.push(DocEdit::ReorderMany {
                                parent_id: slot.parent_id,
                                child_ids: drag.dragged_ids,
                                insert_index: slot.insert_index,
                            });
                        }
                    }
                    effects.redraw = true;
                }
            }
            OverlayEvent::OpenSlashMenu {
                block_id,
                utf16_offset,
            } => {
                let Some(scene) = scene else {
                    return effects;
                };
                if scene.layout.block(&block_id).is_none() {
                    return effects;
                }
                let utf16_offset = utf16_offset.min(text_len(scene, &block_id));
                self.open_slash(block_id, utf16_offset, false, now_ms);
                if let Some(menu) = self.open_slash_mut() {
                    menu.context.flatten_submenus = scene.form_factor.is_touch_form_factor();
                }
                effects.slash_preview_timer = true;
                effects.redraw = true;
            }
            OverlayEvent::SetSlashQuery { query, in_document } => {
                if self.set_slash_query(query, in_document) {
                    if let Some(menu) = self.open_slash_mut() {
                        menu.hover_since_ms = now_ms;
                    }
                    effects.slash_preview_timer = true;
                    effects.redraw = true;
                }
            }
            OverlayEvent::CloseSlashMenu => {
                effects.redraw = self.close_slash(now_ms);
            }
            OverlayEvent::SlashHover(index) => self.slash_hover(index, now_ms, &mut effects),
            OverlayEvent::SlashExecute(index) => {
                self.execute_slash(Some(index), now_ms, &mut effects);
            }
            OverlayEvent::SlashSubmenuHover(index) => {
                self.slash_submenu_hover(index, now_ms, &mut effects);
            }
            OverlayEvent::SlashSubmenuExecute(index) => {
                self.execute_slash_submenu(Some(index), now_ms, &mut effects);
            }
            OverlayEvent::SlashScroll(delta) => {
                if let Some(menu) = self.open_slash_mut() {
                    // Clamped to the list when the menu is laid out.
                    menu.scroll = (menu.scroll - delta).max(0.0);
                    effects.redraw = true;
                }
            }
            OverlayEvent::HighlightMenuScroll(delta) => {
                // Clamped to the menu when it is laid out.
                self.highlight_menu_scroll = (self.highlight_menu_scroll - delta).max(0.0);
                effects.redraw = true;
            }
            OverlayEvent::FormatMoreMenuScroll(delta) => {
                self.format_more_menu_scroll = (self.format_more_menu_scroll - delta).max(0.0);
                effects.redraw = true;
            }
            // The selection is the editor's; the view sets it there.
            OverlayEvent::SetSelection(_) => {}
            OverlayEvent::CreateComment => {}
            OverlayEvent::KeyboardToolbarHostAction(id) => {
                effects.host_action = self.take_keyboard_toolbar_host_action(id);
                effects.redraw = effects.host_action.is_some();
            }
            OverlayEvent::HostAction(index) => {
                self.run_toolbar_host_action(index, &mut effects);
            }
            OverlayEvent::CodeToolbarHostAction { block_id, index } => {
                self.run_code_toolbar_host_action(block_id, index, now_ms, &mut effects);
            }
            OverlayEvent::ImageToolbarHostAction { block_id, index } => {
                self.run_image_toolbar_host_action(block_id, index, &mut effects);
            }
            OverlayEvent::Format(action) => {
                self.format(action, now_ms, &mut effects);
                if self.toolbar_submenu().is_some() {
                    self.hovered_tooltip = None;
                }
            }
            OverlayEvent::FormatTurnInto(command) => {
                self.close_toolbar_submenu();
                effects.edits.push(DocEdit::TurnInto(command));
                effects.redraw = true;
            }
            OverlayEvent::FormatTextColor(color) => {
                self.close_toolbar_submenu();
                effects.edits.push(DocEdit::ColorMark {
                    key: "color",
                    value: color.fg_css_var(),
                });
                effects.redraw = true;
            }
            OverlayEvent::FormatBgColor(color) => {
                self.close_toolbar_submenu();
                effects.edits.push(DocEdit::ColorMark {
                    key: "background",
                    value: color.bg_css_var(),
                });
                effects.redraw = true;
            }
            OverlayEvent::FormatMore(action) => {
                self.close_toolbar_submenu();
                effects.edits.push(DocEdit::FormatMore(action));
                effects.redraw = true;
            }
            OverlayEvent::FocusLinkField(field) => {
                effects.redraw = self.focus_link_field(field);
            }
            OverlayEvent::LinkFieldClick {
                field,
                offset,
                extend,
            } => {
                let changed = self.focus_link_field(field);
                effects.redraw =
                    self.place_link_caret(field, offset, extend && !changed) || changed;
            }
            OverlayEvent::LinkApply => self.apply_link(false, &mut effects),
            OverlayEvent::LinkRemove => self.apply_link(true, &mut effects),
            OverlayEvent::Paste(text) => effects.redraw = self.link_insert(&text),
            OverlayEvent::ToggleChecked(block_id) => {
                self.toggle_checked(block_id, scene, now_ms, &mut effects);
            }
            OverlayEvent::ToggleCollapsed(block_id) => {
                self.toggle_collapsed(block_id, scene, now_ms, &mut effects);
            }
            OverlayEvent::CopyCode(block_id) => {
                if let Some(scene) = scene
                    && let Some(BlockContent::Code { text, .. }) =
                        scene.snapshot.block(&block_id).map(|node| &node.content)
                {
                    self.copied_generation += 1;
                    self.copied = Some((block_id, self.copied_generation));
                    effects.clipboard = Some(text.clone());
                    effects.copied_timer = Some(self.copied_generation);
                    effects.redraw = true;
                }
            }
            OverlayEvent::ToggleCodeWrap(block_id) => {
                super::helpers::push_toggle_code_wrap(block_id, scene, &mut effects);
            }
            OverlayEvent::SetCodeLanguage { .. }
            | OverlayEvent::OpenCodeLangPicker(_)
            | OverlayEvent::CodeLangPickerScroll { .. }
            | OverlayEvent::CodeLangPickerHover(_)
            | OverlayEvent::SetBlockScrollX { .. }
            | OverlayEvent::StartBlockHScrollDrag { .. }
            | OverlayEvent::CloseCodeLangPicker
            | OverlayEvent::ToggleCodeLineNumber(_)
            | OverlayEvent::ToggleCodeCollapsed(_)
            | OverlayEvent::OpenImageLightbox(_)
            | OverlayEvent::ImageLightboxZoom(_)
            | OverlayEvent::ImageLightboxActualSize
            | OverlayEvent::ImageLightboxPan { .. }
            | OverlayEvent::ImageLightboxDragStart { .. }
            | OverlayEvent::ImageLightboxDragMove { .. }
            | OverlayEvent::ImageLightboxDragEnd
            | OverlayEvent::ImageLightboxBackdropClick
            | OverlayEvent::TouchContextBarScroll(_)
            | OverlayEvent::CloseImageLightbox
            | OverlayEvent::CalloutAction { .. }
            | OverlayEvent::CloseCalloutIconPicker => {
                self.handle_code_and_media_event(&event, scene, now_ms, &mut effects);
            }
            OverlayEvent::ToggleCodePreview(_) | OverlayEvent::ExternalEmbedInteract { .. } => {}
            OverlayEvent::DragStart(block_id) => {
                self.start_drag(block_id, Vec::new(), now_ms);
                effects.redraw = true;
            }
            OverlayEvent::DragHandlePress { block_id, anchor } => {
                self.start_drag_with_anchor(block_id, Vec::new(), Some(anchor), now_ms);
                effects.redraw = true;
            }
            OverlayEvent::AddBlockBelow(block_id) => {
                effects
                    .edits
                    .push(DocEdit::InsertParagraphBelow { block_id });
                effects.redraw = true;
            }
            OverlayEvent::MarqueeStart { x, y } => {
                if let Some(scene) = scene {
                    self.handle_marquee_start(scene, x, y, now_ms, &mut effects);
                }
            }
            OverlayEvent::OpenDocMenuScroll { delta } => {
                effects.redraw = self.scroll_open_doc_menu(delta);
            }
            OverlayEvent::OpenEquationEditor { target, initial } => {
                self.open_equation_editor(target, initial, now_ms);
                effects.redraw = true;
            }
            OverlayEvent::EquationApply => self.apply_equation(now_ms, &mut effects),
            OverlayEvent::EquationClick { x, y, shift } => {
                if let Some(editor) = self.equation_editor_mut()
                    && editor.click_at(x, y, shift)
                {
                    effects.redraw = true;
                }
            }
            OverlayEvent::CloseEquationEditor => {
                if self.close_equation_editor_at(now_ms) {
                    effects.restore_editor_focus = true;
                    effects.redraw = true;
                }
            }
            OverlayEvent::OpenBookmarkPrompt { block_id } => {
                self.open_bookmark_prompt(block_id.clone(), now_ms);
                effects.redraw = true;
            }
            OverlayEvent::EditCaption { .. }
            | OverlayEvent::CaptionMouseDown { .. }
            | OverlayEvent::CodeMoreAction { .. } => {}
            OverlayEvent::ToggleCodeMoreMenu(block_id) => {
                self.toggle_code_more_menu(block_id, now_ms);
                effects.redraw = true;
            }
            OverlayEvent::CloseCodeMoreMenu => {
                if self.close_code_more_menu(now_ms) {
                    effects.redraw = true;
                }
            }
            OverlayEvent::BookmarkApply => self.apply_bookmark(now_ms, &mut effects),
            OverlayEvent::CardAliasClick {
                field,
                offset,
                shift,
            } => {
                effects.redraw = self.click_card_alias_field(field, offset, shift);
            }
            OverlayEvent::CardAliasDragMove { x, y } => {
                effects.redraw = self.drag_card_alias_description(x, y);
            }
            OverlayEvent::CardAliasDragEnd => self.end_card_alias_drag(),
            OverlayEvent::CardAliasScroll(y) => {
                effects.redraw = self.scroll_card_alias_description(y)
            }
            OverlayEvent::CardAliasReset => self.reset_card_alias(now_ms, &mut effects),
            OverlayEvent::CloseBookmarkPrompt if self.close_bookmark_prompt_at(now_ms) => {
                effects.redraw = true;
            }
            OverlayEvent::CloseBookmarkPrompt => {}
            OverlayEvent::CloseLinkField => self.dismiss_link_popover(false, &mut effects),
            OverlayEvent::DismissLinkCreate => self.dismiss_link_popover(true, &mut effects),
            OverlayEvent::KeyboardToolbarScroll(delta_x) => {
                effects.redraw =
                    scene.is_some_and(|s| self.scroll_keyboard_toolbar_strip(s, delta_x));
            }
            OverlayEvent::KeyboardToolbarPanelScroll(delta_y) => {
                effects.redraw =
                    scene.is_some_and(|s| self.scroll_active_keyboard_tool_panel(s, delta_y));
            }
            OverlayEvent::LinkedDocScroll(delta) => {
                if let Some(menu) = self.linked_doc_menu_mut() {
                    menu.scroll = (menu.scroll - delta).max(0.0);
                    menu.reveal_selected = false;
                    effects.redraw = true;
                }
            }
            OverlayEvent::CloseLinkPopup => effects.redraw = self.close_link_popup(now_ms),
            OverlayEvent::CloseContextMenu => effects.redraw = self.close_context_menu(now_ms),
            OverlayEvent::SetToolbarTooltip(tip) => {
                let tip = tip
                    .filter(|_| self.block_submenu.is_none() && self.toolbar_submenu().is_none());
                if self.hovered_tooltip != tip {
                    self.hovered_tooltip = tip;
                    effects.redraw = true;
                }
            }
            OverlayEvent::ToggleBlockSubmenu(sub) => {
                if self.block_submenu.as_ref() == Some(&sub) {
                    self.close_block_submenu();
                } else {
                    self.close_callout_icon_picker();
                    let measured = !matches!(
                        sub,
                        BlockToolbarSubmenu::LinkPopupView | BlockToolbarSubmenu::LinkPopupMore
                    );
                    self.block_submenu = Some(sub);
                    self.block_submenu_measure.set(if measured {
                        MeasuredOverlayRect::Pending
                    } else {
                        MeasuredOverlayRect::Hidden
                    });
                }
                self.hovered_tooltip = None;
                effects.redraw = true;
            }
            OverlayEvent::EmbedToolbarAction { .. }
            | OverlayEvent::CloseBlockSubmenu
            | OverlayEvent::OpenLinkedDocMenu { .. }
            | OverlayEvent::SetLinkedDocQuery(_)
            | OverlayEvent::LinkedDocHover(_)
            | OverlayEvent::LinkedDocSelect(_)
            | OverlayEvent::LinkedDocClick(_)
            | OverlayEvent::LinkedDocExpandMore
            | OverlayEvent::CloseLinkedDocMenu
            | OverlayEvent::LinkedDocDatePickerAction(_)
            | OverlayEvent::LinkedDocPickDate(_)
            | OverlayEvent::CloseLinkedDocDatePicker
            | OverlayEvent::CreateLinkedDoc { .. }
            | OverlayEvent::LinkPopupAction(_)
            | OverlayEvent::KeyboardToolbar(_)
            | OverlayEvent::InsertImageBytes { .. }
            | OverlayEvent::InsertAttachmentBytes { .. }
            | OverlayEvent::SelectImageBlock(_)
            | OverlayEvent::SelectBlock(_)
            | OverlayEvent::OpenBookmarkUrl(_)
            | OverlayEvent::BookmarkToolbarAction { .. }
            | OverlayEvent::ImageResizeStart { .. }
            | OverlayEvent::ImageToolbarAction { .. }
            | OverlayEvent::FocusTableCell { .. }
            | OverlayEvent::TableCellMouseDown { .. }
            | OverlayEvent::Audio { .. }
            | OverlayEvent::AttachmentPdfPage { .. }
            | OverlayEvent::SelectAttachmentBlock(_)
            | OverlayEvent::AttachmentToolbarAction { .. }
            | OverlayEvent::PdfViewer(_)
            | OverlayEvent::OpenEmbedDoc { .. }
            | OverlayEvent::JumpToSurfaceRef { .. }
            | OverlayEvent::LongPressWord { .. }
            | OverlayEvent::OpenContextMenu { .. }
            | OverlayEvent::ContextMenuAction(_) => {}
        }
        effects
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
