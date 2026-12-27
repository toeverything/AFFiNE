use ui::{
    AnyElement, Context, EntityInputHandler, IntoElement, KeyDownEvent, Keystroke, Styled, Window,
    div, px,
};

use crate::{PlaygroundMode, PlaygroundView, overlays::LinkBar};

impl PlaygroundView {
    /// Whether the editor's document input owns keyboard focus.
    pub fn editor_input_is_focused(&self, window: &Window) -> bool {
        self.editor_focus.is_focused(window)
    }

    /// Cancel the active editor input's composition without writing text to the document.
    pub fn cancel_active_composition(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.page_find_has_focus(window, cx) {
            return self.cancel_find_composition(window, cx);
        }
        if self.marked_text_range(window, cx).is_none() {
            return false;
        }
        self.replace_and_mark_text_in_range(None, "", None, window, cx);
        true
    }

    /// A layer of the dismiss stack of the window while a modal surface of the editor is open:
    /// the image lightbox, the PDF viewer, the record peek, the bookmark prompt, or the
    /// `Create linked doc` dialog. The host then routes `Escape` to the surface also while the
    /// focus is outside the editor, as the document-level `Escape` of the Web modals does.
    pub(crate) fn modal_surface_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.overlays.image_lightbox().is_some()
            || self.pdf_viewer.is_open()
            || self.database_record_sheet().is_some()
            || self.overlays.bookmark_prompt().is_some();
        if !open {
            return None;
        }
        let view = cx.entity().downgrade();
        let layer = ui_kit::dismiss_layer(
            ("editor-modal-surface", cx.entity_id()),
            div().absolute().size(px(0.0)),
            move |window, app| {
                let escape = KeyDownEvent {
                    keystroke: Keystroke::parse("escape").expect("escape keystroke"),
                    is_held: false,
                    prefer_character_input: false,
                };
                let _ = view.update(app, |view, cx| {
                    view.dismiss_transient_on_escape(&escape, window, cx)
                });
            },
        );
        Some(layer.restore_focus(false).into_any_element())
    }

    /// Cancel the active composition or dismiss one transient editor interaction.
    /// A body caret, block selection, or single-cell edit does not claim Escape on its own.
    pub fn dismiss_transient_on_escape(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        debug_assert_eq!(event.keystroke.key, "escape");
        if self.cancel_active_composition(window, cx) || self.pdf_viewer_key_down(event, cx) {
            return true;
        }
        if std::mem::take(&mut self.touch_selection_menu_open) {
            cx.notify();
            return true;
        }
        if self.doc_panel_tab.take().is_some() {
            cx.notify();
            return true;
        }
        if self.overlay_key_down(event, window, cx) {
            return true;
        }
        if self.overlays.keyboard_toolbar_active_panel().is_some() {
            self.overlays.close_keyboard_toolbar_panel();
            cx.notify();
            return true;
        }
        if self.image_resize_drag.is_some() {
            self.cancel_image_resize_drag();
            cx.notify();
            return true;
        }
        if self.scrollbar_drag.take().is_some()
            || self.audio.cancel_scrub()
            || self.overlays.table_hover.add_drag.take().is_some()
        {
            cx.notify();
            return true;
        }
        if self.table_cell_key_down(event, window, cx)
            || self.caption_editor_key_down(event, window, cx)
            || self.dismiss_database_transient_on_escape(window, cx)
            || self.close_page_find(window, cx)
        {
            return true;
        }
        self.mode == PlaygroundMode::Edgeless
            && (self.edgeless_close_link_picker(window, cx)
                || self.dismiss_edgeless_transient_on_escape(event, window, cx))
    }

    pub(super) fn route_editor_key_before_document(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let escape = event.keystroke.key == "escape";
        let handled = if escape {
            if self.dismiss_transient_on_escape(event, window, cx) {
                true
            } else if !self.editor_input_is_focused(window)
                && self.editor_focus.contains_focused(window, cx)
            {
                return true;
            } else if self.mode == PlaygroundMode::Edgeless {
                self.edgeless_key_down(event, window, cx)
            } else {
                self.table_cell.is_some() || self.database_authoring_key_down(event, window, cx)
            }
        } else if self.page_find_has_focus(window, cx) {
            return true;
        } else if self.pdf_viewer_key_down(event, cx) {
            true
        } else {
            if std::mem::take(&mut self.touch_selection_menu_open) {
                cx.notify();
            }
            if self.mode == PlaygroundMode::Edgeless {
                // A canvas caption owns its keys, including text sent through the input handler.
                if self.caption_editor.is_some() {
                    let handled = self.caption_editor_key_down(event, window, cx);
                    if handled {
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                    return true;
                }
                if self.edgeless_key_down(event, window, cx) {
                    window.prevent_default();
                    cx.stop_propagation();
                    return true;
                }
                if self.edgeless.authoring.editing_spatial_block().is_none() {
                    return true;
                }
            }
            if self.editor.preedit.is_some() || event.prefer_character_input {
                return true;
            }
            if self.overlay_key_down(event, window, cx) {
                true
            } else {
                if self
                    .overlays
                    .active_text_field()
                    .is_some_and(LinkBar::composing)
                {
                    return true;
                }
                if self.table_cell_key_down(event, window, cx)
                    || self.caption_editor_key_down(event, window, cx)
                {
                    true
                } else if self.table_cell.is_some() || self.caption_editor.is_some() {
                    return true;
                } else {
                    self.database_authoring_key_down(event, window, cx)
                }
            }
        };
        if handled {
            window.prevent_default();
            cx.stop_propagation();
        }
        handled
    }
}
