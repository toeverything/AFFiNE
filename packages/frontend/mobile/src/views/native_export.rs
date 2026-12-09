use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px,
};
use ui_tokens::icons;

use crate::{
    ExportFormat, ExportPayload, MobileAppState, MobileSheet,
    export::{ExportError, ExportScope},
    strings::MobileStrings,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    sheet_actions::{RowTone, action_row},
};

#[derive(Default)]
pub(super) struct NativeExport {
    enabled: bool,
    ready: Option<ExportPayload>,
    window: Option<ui::AnyWindowHandle>,
}

impl MobileShellView {
    pub fn enable_native_export(&mut self, supports_image: bool) {
        self.native_export.enabled = true;
        self.state.export.supports_image = supports_image;
    }

    pub(super) fn sync_export_scope(&mut self, window: &ui::Window) {
        self.native_export.window = Some(window.window_handle());
        let scope = self.export_scope();
        self.state.export.discard_if_scope_changed(scope.as_ref());
        if !self.state.export.busy() {
            self.native_export.ready = None;
        }
    }

    pub fn take_native_export(&mut self) -> Option<ExportPayload> {
        let payload = self.native_export.ready.take()?;
        self.native_export_is_current(payload.generation)
            .then_some(payload)
    }

    fn export_scope(&self) -> Option<ExportScope> {
        self.public_view
            .is_none()
            .then(|| ExportScope::current(&self.state))
            .flatten()
    }

    pub fn native_export_is_current(&self, generation: u64) -> bool {
        self.state
            .export
            .accepts(generation, self.export_scope().as_ref())
    }

    pub fn finish_native_export(&mut self, generation: u64, success: bool, cx: &mut Context<Self>) {
        if !self.native_export_is_current(generation) {
            return;
        }
        self.state.export.reset();
        if success {
            let now = self.now_ms(cx);
            self.state.close_sheet(now);
        } else {
            self.state.export.message = Some(ExportError::ShareFailed);
        }
        cx.notify();
    }

    pub(super) fn perform_export_a11y_action(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        if self.state.active_sheet != MobileSheet::Export {
            return false;
        }
        let format = self.state.export_formats().find(|format| format.id() == id);
        format.is_some_and(|format| self.start_export(format, cx))
    }

    fn start_export(&mut self, format: ExportFormat, cx: &mut Context<Self>) -> bool {
        if self.state.export.busy() || !self.state.export_formats().any(|item| item == format) {
            return false;
        }
        let Some(scope) = self.export_scope() else {
            return false;
        };
        if !self.native_export.enabled || cfg!(target_family = "wasm") {
            self.state.export.message = Some(ExportError::HostUnavailable);
            cx.notify();
            return true;
        }
        #[cfg(not(target_family = "wasm"))]
        self.prepare_native_export(format, scope, cx);
        #[cfg(target_family = "wasm")]
        let _ = scope;
        true
    }

    #[cfg(not(target_family = "wasm"))]
    fn prepare_native_export(
        &mut self,
        format: ExportFormat,
        scope: ExportScope,
        cx: &mut Context<Self>,
    ) {
        use ui::AppContext;

        let Some(editor) = self.page_editor().cloned() else {
            self.state.export.message = Some(ExportError::EmptyDocument);
            cx.notify();
            return;
        };
        let mode = scope.mode;
        let Some(generation) = self.state.export.start(scope) else {
            return;
        };
        let snapshot = editor.read(cx).page_snapshot();
        let filename =
            crate::export::filename(snapshot.map_or("", |snapshot| snapshot.title()), format);
        let snapshot = if format == ExportFormat::Png {
            None
        } else {
            snapshot.cloned()
        };
        let workspace = self.state.active_workspace();
        let store = self
            .connection
            .as_ref()
            .filter(|connection| connection.is_workspace(workspace))
            .map(|connection| connection.host.clone());
        let source_window = self.native_export.window;
        let background = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            if !view
                .update(cx, |shell, _| shell.native_export_is_current(generation))
                .unwrap_or(false)
            {
                return;
            }
            let result = if format == ExportFormat::Png {
                source_window
                    .ok_or(ExportError::CaptureUnavailable)
                    .and_then(|window| {
                        cx.update_window(window, |_, window, app| {
                            playground::PlaygroundView::capture_full_document_png_with_scale(
                                &editor,
                                window,
                                window.scale_factor(),
                                app,
                            )
                        })
                        .map_err(|_| ExportError::CaptureUnavailable)?
                        .map_err(ExportError::from)
                    })
            } else {
                background
                    .spawn(async move {
                        let snapshot = snapshot.ok_or(ExportError::EmptyDocument)?;
                        crate::export::document_bytes(snapshot, mode, format, store.as_ref())
                    })
                    .await
            };
            let _ = view.update(cx, |shell, cx| {
                if !shell.native_export_is_current(generation) {
                    return;
                }
                match result {
                    Ok(bytes) if !bytes.is_empty() => {
                        shell.native_export.ready = Some(ExportPayload {
                            generation,
                            filename,
                            format,
                            bytes,
                        })
                    }
                    Ok(_) => {
                        shell.state.export.reset();
                        shell.state.export.message = Some(ExportError::EmptyDocument);
                    }
                    Err(error) => {
                        shell.state.export.reset();
                        shell.state.export.message = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn export_format_icon(format: ExportFormat) -> ui_tokens::icons::IconDef {
    match format {
        ExportFormat::Markdown => icons::EXPORT_TO_MARKDOWN,
        ExportFormat::Png => icons::EXPORT_TO_PNG,
        ExportFormat::Pdf => icons::EXPORT_TO_PDF,
    }
}

pub(super) fn render_sheet(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let mut rows = div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(22.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .overflow_hidden();
    for (index, format) in state.export_formats().enumerate() {
        let icon = export_format_icon(format);
        let mut row = action_row(
            format.id(),
            icon,
            format.label(),
            RowTone::Plain,
            palette,
            dir,
            a11y_bounds,
        );
        if index != 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        if state.export.busy() {
            row = row.opacity(0.55);
        } else if accepts_input {
            row = row.on_click(cx.listener(move |shell, _, _, cx| {
                shell.start_export(format, cx);
            }));
        }
        rows = rows.child(row);
    }
    let mut content = div().w_full().flex().flex_col().gap(px(10.0));
    if let Some(message) = state.export_status(strings) {
        content = content.child(
            div()
                .id("mobile.sheet.export.status")
                .snapshot(
                    ui::snap_id!("mobile.sheet.export.status"),
                    Some("mobile.sheet.panel"),
                )
                .relative()
                .w_full()
                .px(px(4.0))
                .text_size(px(14.0))
                .text_color(if state.export.busy() {
                    palette.text_secondary
                } else {
                    palette.danger
                })
                .align_start_for(dir)
                .child(a11y_bounds_probe(
                    "mobile.sheet.export.status",
                    a11y_bounds.clone(),
                ))
                .child(message),
        );
    }
    content.child(rows).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_sheet_uses_dedicated_pdf_and_markdown_icons() {
        assert_eq!(export_format_icon(ExportFormat::Pdf), icons::EXPORT_TO_PDF);
        assert_eq!(
            export_format_icon(ExportFormat::Markdown),
            icons::EXPORT_TO_MARKDOWN
        );
        assert_eq!(export_format_icon(ExportFormat::Png), icons::EXPORT_TO_PNG);
    }
}
