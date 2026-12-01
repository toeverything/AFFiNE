//! Editor font, code block line number, and Edgeless defaults sync across mounted views.

use blocksuite_editor::edgeless::EdgelessDefaults;
use ui::Context;

use super::DesktopEditorHost;
use crate::{
    state::{DesktopAppState, EditorFontPreferences},
    workbench::DesktopShellView,
};

impl DesktopEditorHost {
    pub(crate) fn sync_editor_settings(
        &mut self,
        state: &DesktopAppState,
        cx: &mut Context<DesktopShellView>,
    ) {
        self.sync_editor_font(state.editor_font, cx);
        self.sync_code_line_numbers(state.editor_settings.code_block_line_numbers, cx);
        self.sync_edgeless_defaults(&state.editor_settings.edgeless_defaults, cx);
    }

    pub(crate) fn sync_edgeless_defaults(
        &mut self,
        defaults: &EdgelessDefaults,
        cx: &mut Context<DesktopShellView>,
    ) {
        if &self.edgeless_defaults == defaults {
            return;
        }
        self.edgeless_defaults = defaults.clone();
        for mounted in self.pane_editors.values().chain(self.peek_editor.iter()) {
            mounted.entity.update(cx, |view, cx| {
                view.set_edgeless_defaults(defaults.clone(), cx);
            });
        }
    }

    pub(crate) fn sync_editor_font(
        &mut self,
        font: EditorFontPreferences,
        cx: &mut Context<DesktopShellView>,
    ) {
        if self.editor_font == font {
            return;
        }
        self.editor_font = font;
        for mounted in self.pane_editors.values().chain(self.peek_editor.iter()) {
            mounted.entity.update(cx, |view, cx| {
                view.set_editor_font_style(font.style, cx);
                view.set_editor_font_size(f32::from(font.size()), cx);
            });
        }
    }

    pub(crate) fn sync_code_line_numbers(
        &mut self,
        show: bool,
        cx: &mut Context<DesktopShellView>,
    ) {
        if self.hide_code_line_numbers == !show {
            return;
        }
        self.hide_code_line_numbers = !show;
        for mounted in self.pane_editors.values().chain(self.peek_editor.iter()) {
            mounted.entity.update(cx, |view, cx| {
                view.set_default_code_line_numbers(show, cx);
            });
        }
    }
}
