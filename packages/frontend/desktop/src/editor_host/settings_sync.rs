//! Editor language, font, code block line number, Edgeless scroll/defaults, and image antialiasing
//! sync across mounted views.

use blocksuite_editor::{block_flow::EditorTypography, edgeless::EdgelessDefaults};
use playground::{PlaygroundMode, PlaygroundView};
use ui::Context;
use ui_tokens::ThemeMode;

use super::DesktopEditorHost;
use crate::{
    doc_store::DesktopDocStore,
    state::{DesktopAppState, EditorFontPreferences, resolve_doc_edgeless_theme},
    workbench::DesktopShellView,
};

#[derive(Default)]
pub(super) struct HostEditorSettings {
    pub(super) editor_font: EditorFontPreferences,
    pub(super) hide_code_line_numbers: bool,
    pub(super) edgeless_defaults: EdgelessDefaults,
    pub(super) edgeless_scroll_zoom: bool,
    pub(super) doc_canvas_view: playground::DocCanvasView,
    pub(super) locale: ui_i18n::Locale,
}

impl HostEditorSettings {
    pub(super) fn apply_to_new_view(
        &self,
        view: &mut PlaygroundView,
        cx: &mut Context<PlaygroundView>,
    ) {
        view.set_locale(self.locale, cx);
        view.set_editor_typography(editor_typography(&self.editor_font, cx), cx);
        view.set_default_code_line_numbers(!self.hide_code_line_numbers, cx);
        view.set_edgeless_defaults(self.edgeless_defaults.clone(), cx);
        view.set_edgeless_scroll_zoom(self.edgeless_scroll_zoom);
        view.set_doc_canvas_view(self.doc_canvas_view);
    }
}

fn editor_typography(font: &EditorFontPreferences, app: &ui::App) -> EditorTypography {
    use playground::EditorFontStyle::Custom;

    let family = font.custom_family.as_ref().filter(|family| {
        if font.style != Custom {
            return false;
        }
        let names = app.text_system().all_font_names();
        #[cfg(not(any(target_family = "wasm", target_os = "ios", target_os = "android")))]
        if family.as_ref() == playground::EditorFontStyle::Serif.family() {
            return PlaygroundView::register_editor_serif_with_families(app, &names);
        }
        names.iter().any(|name| name == family.as_ref())
    });
    EditorTypography::new(font.style, f32::from(font.size())).with_custom_family(family.cloned())
}

/// Resolve the rendered theme for `doc_id` in `mode`: Page mode uses `app_theme`, while Edgeless
/// mode honors the document's `edgelessColorTheme` property (`"dark"` / `"light"` / `"system"`).
pub(super) fn effective_doc_theme(
    mode: PlaygroundMode,
    doc_id: &str,
    app_theme: ThemeMode,
    store: &DesktopDocStore,
) -> ThemeMode {
    match mode {
        PlaygroundMode::Page => app_theme,
        PlaygroundMode::Edgeless => {
            let doc_theme = store.doc_edgeless_color_theme(doc_id);
            resolve_doc_edgeless_theme(doc_theme.as_deref(), app_theme)
        }
    }
}

impl DesktopEditorHost {
    pub(crate) fn sync_editor_settings(
        &mut self,
        state: &DesktopAppState,
        cx: &mut Context<DesktopShellView>,
    ) {
        self.sync_editor_locale(state.locale(), cx);
        self.sync_editor_font(&state.editor_font, cx);
        self.sync_code_line_numbers(state.editor_settings.code_block_line_numbers, cx);
        self.sync_edgeless_defaults(&state.editor_settings.edgeless_defaults, cx);
        self.sync_edgeless_scroll_zoom(state.editor_settings.edgeless_scroll_zoom, cx);
        self.sync_doc_canvas_view(state.editor_settings.doc_canvas_view, cx);
    }

    pub(crate) fn sync_doc_canvas_view(
        &mut self,
        view: playground::DocCanvasView,
        cx: &mut Context<DesktopShellView>,
    ) {
        if self.host_settings.doc_canvas_view == view {
            return;
        }
        self.host_settings.doc_canvas_view = view;
        for mounted in self.pane_editors.values().chain(self.peek_editor.iter()) {
            mounted
                .entity
                .update(cx, |editor, _| editor.set_doc_canvas_view(view));
        }
    }

    pub(crate) fn sync_editor_locale(
        &mut self,
        locale: ui_i18n::Locale,
        cx: &mut Context<DesktopShellView>,
    ) {
        if self.host_settings.locale == locale {
            return;
        }
        self.host_settings.locale = locale;
        for mounted in self.pane_editors.values().chain(self.peek_editor.iter()) {
            mounted
                .entity
                .update(cx, |view, cx| view.set_locale(locale, cx));
        }
    }

    pub(crate) fn sync_edgeless_scroll_zoom(
        &mut self,
        enabled: bool,
        cx: &mut Context<DesktopShellView>,
    ) {
        if self.host_settings.edgeless_scroll_zoom == enabled {
            return;
        }
        self.host_settings.edgeless_scroll_zoom = enabled;
        for mounted in self.pane_editors.values().chain(self.peek_editor.iter()) {
            mounted.entity.update(cx, |view, _| {
                view.set_edgeless_scroll_zoom(enabled);
            });
        }
    }

    pub(crate) fn sync_edgeless_defaults(
        &mut self,
        defaults: &EdgelessDefaults,
        cx: &mut Context<DesktopShellView>,
    ) {
        if &self.host_settings.edgeless_defaults == defaults {
            return;
        }
        self.host_settings.edgeless_defaults = defaults.clone();
        for mounted in self.pane_editors.values().chain(self.peek_editor.iter()) {
            mounted.entity.update(cx, |view, cx| {
                view.set_edgeless_defaults(defaults.clone(), cx);
            });
        }
    }

    pub(crate) fn sync_editor_font(
        &mut self,
        font: &EditorFontPreferences,
        cx: &mut Context<DesktopShellView>,
    ) {
        if &self.host_settings.editor_font == font {
            return;
        }
        self.host_settings.editor_font = font.clone();
        if self.pane_editors.is_empty() && self.peek_editor.is_none() {
            return;
        }
        let typography = editor_typography(font, cx);
        for mounted in self.pane_editors.values().chain(self.peek_editor.iter()) {
            mounted.entity.update(cx, |view, cx| {
                view.set_editor_typography(typography.clone(), cx);
            });
        }
    }

    pub(crate) fn sync_code_line_numbers(
        &mut self,
        show: bool,
        cx: &mut Context<DesktopShellView>,
    ) {
        if self.host_settings.hide_code_line_numbers == !show {
            return;
        }
        self.host_settings.hide_code_line_numbers = !show;
        for mounted in self.pane_editors.values().chain(self.peek_editor.iter()) {
            mounted.entity.update(cx, |view, cx| {
                view.set_default_code_line_numbers(show, cx);
            });
        }
    }
}
