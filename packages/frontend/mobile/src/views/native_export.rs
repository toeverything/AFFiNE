use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use crate::{
    ExportFormat, ExportOutcome, ExportPayload, MobileAppState, MobileSheet,
    export::{ExportError, ExportScope},
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    sheet_actions::{RowTone, action_row},
};

#[cfg(not(target_family = "wasm"))]
#[derive(Default)]
struct SaveResult {
    outcome: std::cell::Cell<Option<ExportOutcome>>,
    waker: std::cell::Cell<Option<std::task::Waker>>,
}

#[cfg(not(target_family = "wasm"))]
struct PendingSave(std::rc::Rc<SaveResult>);

#[cfg(not(target_family = "wasm"))]
impl Drop for PendingSave {
    fn drop(&mut self) {
        if self.0.outcome.get().is_none() {
            self.0.outcome.set(Some(ExportOutcome::Dismissed));
        }
        if let Some(waker) = self.0.waker.take() {
            waker.wake();
        }
    }
}

#[derive(Default)]
pub(super) struct NativeExport {
    #[cfg(not(target_family = "wasm"))]
    bound_editor: Option<(ui::EntityId, u64)>,
    #[cfg(not(target_family = "wasm"))]
    save: Option<PendingSave>,
    ready: Option<ExportPayload>,
    window: Option<ui::AnyWindowHandle>,
}

impl MobileShellView {
    pub fn enable_native_export(&mut self, supports_image: bool) {
        self.state.export.host_supported = true;
        self.state.export.supports_image = supports_image;
    }

    #[cfg(not(target_family = "wasm"))]
    pub(super) fn bind_native_download(&mut self, cx: &mut Context<Self>) {
        if !self.state.export.host_supported {
            return;
        }
        let Some(editor) = self.page_editor().cloned() else {
            return;
        };
        let key = (editor.entity_id(), editor.read(cx).page_generation());
        if self.native_export.bound_editor == Some(key) {
            return;
        }
        self.native_export.bound_editor = Some(key);
        let shell = cx.weak_entity();
        let workspace = self.state.active_workspace().scope.clone();
        editor.update(cx, |editor, cx| {
            editor.set_on_blob_download(Some(Box::new(move |blob, origin, app| {
                let shell = shell.clone();
                let workspace = workspace.clone();
                app.spawn(async move |app| {
                    let source = |shell: &Self, cx: &ui::App| {
                        let editor = shell.page_editor()?;
                        let view = editor.read(cx);
                        (workspace == shell.state.active_workspace().scope
                            && editor.entity_id() == key.0
                            && view.download_origin() == origin
                            && view.active_page_id() == shell.state.page_doc_id())
                        .then(|| editor.clone())
                    };
                    let Ok(Some(reply)) = shell.update(app, |shell, cx| {
                        source(shell, cx)?;
                        shell.start_download(blob, cx)
                    }) else {
                        return false;
                    };
                    let outcome = std::future::poll_fn(|cx| {
                        if let Some(outcome) = reply.outcome.get() {
                            return std::task::Poll::Ready(outcome);
                        }
                        reply.waker.set(Some(cx.waker().clone()));
                        std::task::Poll::Pending
                    })
                    .await;
                    if outcome == ExportOutcome::Dismissed {
                        return false;
                    }
                    shell
                        .update(app, |shell, cx| {
                            let editor = source(shell, cx)?;
                            shell.export_scope()?;
                            if outcome == ExportOutcome::Failed {
                                editor.update(cx, |view, cx| {
                                    let message =
                                        affine_i18n::Key::DocExportExportFailed.t(view.locale());
                                    view.show_timed_context_toast(message, cx);
                                    cx.notify();
                                });
                            }
                            Some(outcome == ExportOutcome::Completed)
                        })
                        .ok()
                        .flatten()
                        .unwrap_or(false)
                })
            })));
            cx.notify();
        });
    }

    #[cfg(not(target_family = "wasm"))]
    fn start_download(
        &mut self,
        blob: playground::DownloadedBlob,
        cx: &mut Context<Self>,
    ) -> Option<std::rc::Rc<SaveResult>> {
        if !self.state.export.host_supported
            || self.state.active_sheet != MobileSheet::None
            || blob.source_id.is_empty()
            || blob.bytes.is_empty()
        {
            return None;
        }
        let scope = self.export_scope()?;
        let generation = self.state.export.start(scope)?;
        let reply = std::rc::Rc::new(SaveResult::default());
        self.native_export.save = Some(PendingSave(reply.clone()));
        self.native_export.ready = Some(ExportPayload::original(generation, blob));
        cx.notify();
        Some(reply)
    }

    pub(super) fn sync_export_scope(&mut self, window: &ui::Window) {
        self.native_export.window = Some(window.window_handle());
        if (self.state.active_sheet == MobileSheet::Export
            || self.state.closing_sheet == Some(MobileSheet::Export))
            && !self.state.can_export_current_doc()
        {
            if self.state.active_sheet == MobileSheet::Export {
                let now_ms = self.state.last_now_ms;
                self.state.close_sheet(now_ms);
            }
            self.state.closing_sheet = None;
        }
        if self.state.export.busy() {
            let scope = self.export_scope();
            self.state.export.discard_if_scope_changed(scope.as_ref());
        }
        if !self.state.export.busy() {
            self.native_export.ready = None;
            #[cfg(not(target_family = "wasm"))]
            {
                self.native_export.save = None;
            }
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

    pub fn finish_native_export(
        &mut self,
        generation: u64,
        outcome: ExportOutcome,
        cx: &mut Context<Self>,
    ) {
        if !self.native_export_is_current(generation) {
            return;
        }
        self.state.export.reset();
        #[cfg(not(target_family = "wasm"))]
        if let Some(save) = self.native_export.save.take() {
            save.0.outcome.set(Some(outcome));
            cx.notify();
            return;
        }
        match outcome {
            ExportOutcome::Completed => {
                let now = self.now_ms(cx);
                self.state.close_sheet(now);
            }
            ExportOutcome::Dismissed => {}
            ExportOutcome::Failed => {
                self.state.export.message = Some(ExportError::ShareFailed);
            }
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
        if self.state.active_sheet != MobileSheet::Export
            || self.state.export.busy()
            || !self.state.export_formats().any(|item| item == format)
        {
            return false;
        }
        let Some(scope) = self.export_scope() else {
            return false;
        };
        if !self.state.can_export_doc(&scope.doc) {
            return false;
        }
        #[cfg(not(target_family = "wasm"))]
        self.prepare_native_export(format, scope, cx);
        #[cfg(target_family = "wasm")]
        let _ = (scope, cx);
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
        self.native_export.save = None;
        self.native_export.ready = None;
        let snapshot = editor.read(cx).page_snapshot();
        let filename =
            crate::export::filename(snapshot.map_or("", |snapshot| snapshot.title()), format);
        let snapshot = if format == ExportFormat::Png {
            None
        } else {
            snapshot.cloned()
        };
        let workspace = self.state.active_workspace();
        let export_ctx = crate::export::ExportDocContext {
            doc_titles: workspace
                .docs()
                .iter()
                .filter(|doc| !doc.title.trim().is_empty())
                .map(|doc| (doc.id.clone(), doc.title.clone()))
                .collect(),
            workspace: crate::state::workspace_account_scope(workspace)
                .is_some()
                .then(|| workspace.scope.server_endpoint.trim())
                .filter(|origin| !origin.is_empty())
                .map(|origin| (origin.to_owned(), workspace.scope.workspace_id.clone())),
        };
        let store = self
            .connection
            .as_ref()
            .filter(|connection| connection.is_workspace(workspace))
            .map(|connection| connection.host.clone());
        let png_preflight = (format == ExportFormat::Png)
            .then(|| editor.update(cx, |view, _| view.prepare_full_document_capture_images()));
        let weak_editor = editor.downgrade();
        drop(editor);
        let source_window = self.native_export.window;
        let background = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            let png_stamp = match png_preflight {
                Some((stamp, Some(waiter))) => {
                    let _ = waiter.await;
                    Some(stamp)
                }
                Some((stamp, None)) => Some(stamp),
                None => None,
            };
            if !view
                .update(cx, |shell, _| shell.native_export_is_current(generation))
                .unwrap_or(false)
            {
                return;
            }
            let result = if format == ExportFormat::Png {
                let Some(stamp) = png_stamp else {
                    return;
                };
                let Some(window) = source_window else {
                    let _ = view.update(cx, |shell, cx| {
                        if shell.native_export_is_current(generation) {
                            shell.state.export.reset();
                            shell.state.export.message = Some(ExportError::CaptureUnavailable);
                            cx.notify();
                        }
                    });
                    return;
                };
                let captured = cx.update_window(window, |_, window, app| {
                    let still_current = view
                        .upgrade()
                        .is_some_and(|shell| shell.read(app).native_export_is_current(generation));
                    let Some(editor) = weak_editor.upgrade() else {
                        return None;
                    };
                    if !still_current || !editor.read(app).matches_capture_stamp(&stamp) {
                        return None;
                    }
                    Some(
                        playground::PlaygroundView::capture_full_document_png_with_scale(
                            &editor,
                            window,
                            window.scale_factor(),
                            app,
                        )
                        .map_err(ExportError::from),
                    )
                });
                match captured {
                    Ok(Some(res)) => res,
                    Ok(None) => {
                        let _ = view.update(cx, |shell, cx| {
                            if shell.native_export_is_current(generation) {
                                shell.state.export.reset();
                                cx.notify();
                            }
                        });
                        return;
                    }
                    Err(_) => Err(ExportError::CaptureUnavailable),
                }
            } else {
                background
                    .spawn(async move {
                        let snapshot = snapshot.ok_or(ExportError::EmptyDocument)?;
                        crate::export::document_bytes_with_context(
                            snapshot,
                            mode,
                            format,
                            store.as_ref(),
                            &export_ctx,
                        )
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
                            content: crate::export::ExportContent::Document(format),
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
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    if !state.can_export_current_doc() {
        return div().into_any_element();
    }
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
    if let Some(message) = state.export_status(locale) {
        content = content.child(
            div()
                .id("mobile.sheet.export.status")
                .snapshot(
                    ui::snap_id!("mobile.sheet.export.status"),
                    Some(ui::snap_id!("mobile.sheet.panel")),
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

#[cfg(all(test, not(target_family = "wasm")))]
mod downloads {
    use super::*;
    use crate::{Locale, seed_showcase_state, state::MobileDocBlock};
    use affine_client::{DirectKind, Origin, blob_ingest::BlobUploadState};
    use playground::{DownloadedBlob, overlays::OverlayEvent};
    use ui::{Application, HeadlessPlatform, WindowOptions, point, prelude::*};

    fn file() -> DownloadedBlob {
        DownloadedBlob {
            source_id: "sample".into(),
            filename: "附件.pdf".into(),
            mime_type: "application/pdf".into(),
            bytes: b"%PDF-1.7\0\xff".to_vec(),
        }
    }

    #[test]
    fn host_completion_codes_distinguish_dismissal_from_failure() {
        use ExportOutcome::{Completed, Dismissed, Failed};
        for (code, expected) in [(0, Failed), (1, Completed), (2, Dismissed), (-1, Failed)] {
            assert_eq!(ExportOutcome::from_host(code), expected);
        }
    }

    #[test]
    fn original_wire_preserves_mime_utf8_and_binary_content() {
        for (name, expected) in [
            ("附件.pdf".into(), "附件.pdf".into()),
            ("👩‍💻.png".into(), "👩‍💻.png".into()),
            ("../a:b.png".into(), "_a_b.png".into()),
            (
                format!("{}.pdf", "界".repeat(100)),
                format!("{}.pdf", "界".repeat(83)),
            ),
        ] {
            let blob = DownloadedBlob {
                filename: name,
                ..file()
            };
            let mut expected_wire = 17_u64.to_be_bytes().to_vec();
            expected_wire.extend([0, 15]);
            expected_wire.extend(b"application/pdf");
            expected_wire.push(expected.len() as u8);
            expected_wire.extend(expected.bytes());
            expected_wire.extend(&blob.bytes);
            let payload = ExportPayload::original(17, blob);
            assert_eq!(payload.document_format(), None);
            assert_eq!(payload.into_host_bytes(), expected_wire);
        }
    }

    #[test]
    fn save_rejects_missing_files_busy_hosts_and_stale_replies() {
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        Application::with_platform(platform).run_embedded(|cx| {
            crate::register_mobile_fonts(cx).unwrap();
            let mut state =
                seed_showcase_state(Locale::En, ui_tokens::ThemeMode::Light, "2026-11-28");
            state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .unwrap();
            window
                .update(cx, |shell, window, cx| {
                    assert!(shell.start_download(file(), cx).is_none());
                    shell.enable_native_export(true);
                    assert!(!shell.start_export(ExportFormat::Pdf, cx));
                    let missing = DownloadedBlob {
                        bytes: vec![],
                        ..file()
                    };
                    assert!(shell.start_download(missing, cx).is_none());
                    let first = shell.start_download(file(), cx).unwrap();
                    assert!(shell.start_download(file(), cx).is_none());
                    let old = shell.take_native_export().unwrap().generation;
                    assert!(shell.take_native_export().is_none());
                    shell
                        .state
                        .open_doc("doc-sync", Origin::Direct(DirectKind::Home));
                    assert!(!shell.native_export_is_current(old));
                    shell.sync_export_scope(window);
                    assert_eq!(first.outcome.get(), Some(ExportOutcome::Dismissed));
                    for outcome in [
                        ExportOutcome::Failed,
                        ExportOutcome::Dismissed,
                        ExportOutcome::Completed,
                    ] {
                        let reply = shell.start_download(file(), cx).unwrap();
                        let generation = shell.take_native_export().unwrap().generation;
                        shell.finish_native_export(old, ExportOutcome::Completed, cx);
                        assert_eq!(reply.outcome.get(), None);
                        shell.finish_native_export(generation, outcome, cx);
                        shell.finish_native_export(generation, ExportOutcome::Failed, cx);
                        assert_eq!(reply.outcome.get(), Some(outcome));
                        assert!(shell.state.export.message.is_none());
                        assert_eq!(shell.state.active_sheet, MobileSheet::None);
                    }
                })
                .unwrap();
        });
    }

    #[test]
    fn media_download_preserves_bytes_and_reports_only_current_results() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_fn(240, 160, |x, y| {
            image::Rgba([
                48 + (x * 160 / 240) as u8,
                110 + (y * 110 / 160) as u8,
                210 - (x * 70 / 240) as u8,
                255,
            ])
        })
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
        let sample = b"Sample attachment. Local simple test only.\n";
        use ExportOutcome::{Completed, Dismissed, Failed};
        for (kind, readonly, outcome, hidden, expected) in [
            ("attachment", false, Failed, false, Some("Export failed")),
            (
                "attachment",
                true,
                Completed,
                false,
                Some("File downloaded"),
            ),
            ("image", false, Completed, false, Some("Image downloaded")),
            ("image", true, Dismissed, false, None),
            ("attachment", true, Failed, true, None),
            ("image", true, Failed, false, Some("Export failed")),
            ("image", false, Completed, true, None),
        ] {
            let (name, bytes) = if kind == "image" {
                ("image.png", png.get_ref().as_slice())
            } else {
                ("示例附件.txt", sample.as_slice())
            };
            let mut state =
                seed_showcase_state(Locale::En, ui_tokens::ThemeMode::Light, "2026-11-28");
            let workspace = state.active_workspace_mut();
            let key = affine_store::blob::compute_blob_key(bytes);
            let doc = workspace.doc_mut("doc-arch").unwrap();
            let mime = if kind == "image" {
                "image/png"
            } else {
                "text/plain"
            };
            doc.blocks = vec![if kind == "image" {
                MobileDocBlock::Image {
                    id: "sample".into(),
                    blob_key: key.clone(),
                    caption: String::new(),
                    width: 240,
                    height: 160,
                    byte_size: bytes.len(),
                    mime_type: mime.into(),
                    upload_state: BlobUploadState::Uploaded,
                }
            } else {
                MobileDocBlock::Attachment {
                    id: "sample".into(),
                    blob_key: key.clone(),
                    name: name.into(),
                    byte_size: bytes.len(),
                    mime_type: mime.into(),
                    upload_state: BlobUploadState::Uploaded,
                }
            }];
            workspace.put_local_blob(&key, mime, bytes.to_vec());
            state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
            if readonly {
                assert!(state.toggle_page_readonly());
            }
            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let handle = std::rc::Rc::new(std::cell::Cell::new(None));
            let out = handle.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::register_mobile_fonts(cx).unwrap();
                let options = WindowOptions {
                    window_bounds: Some(ui::WindowBounds::Windowed(ui::Bounds::new(
                        point(px(0.), px(0.)),
                        ui::size(px(390.), px(844.)),
                    ))),
                    ..WindowOptions::default()
                };
                let win = cx
                    .open_window(options, |_, cx| {
                        cx.new(|cx| MobileShellView::new(state, cx))
                    })
                    .unwrap();
                out.set(Some(win));
            });
            let win = handle.take().unwrap();
            let headless = platform.windows().remove(0);
            headless.request_frame();
            let before = app.update(|cx| {
                win.update(cx, |shell, window, cx| {
                    shell.page_editor().unwrap().update(cx, |view, cx| {
                        assert_eq!(view.page_readonly(), readonly);
                        view.dispatch_overlay(
                            OverlayEvent::SelectBlock("sample".into()),
                            window,
                            cx,
                        );
                        view.document()
                            .workspace
                            .page("doc-arch")
                            .unwrap()
                            .encode_update_v1()
                            .unwrap()
                    })
                })
                .unwrap()
            });
            for enabled in [false, true] {
                if enabled {
                    app.update(|cx| {
                        win.update(cx, |shell, _, cx| {
                            shell.enable_native_export(true);
                            cx.notify();
                        })
                        .unwrap()
                    });
                }
                platform.run_until_parked();
                headless.request_frame();
                let button = app.update(|cx| {
                    win.update(cx, |_, window, _| {
                        if let Some(dir) = std::env::var_os("MOBILE_DOWNLOAD_EVIDENCE") {
                            let stage = if enabled { "after" } else { "before" };
                            let name = format!("{kind}-{stage}-readonly-{readonly}.png");
                            window
                                .render_to_image()
                                .unwrap()
                                .save(std::path::PathBuf::from(dir).join(name))
                                .unwrap();
                        }
                        window
                            .frame_snapshot()
                            .elements
                            .get(&format!("overlay.{kind}_toolbar.download"))
                            .map(|el| el.bounds)
                    })
                    .unwrap()
                });
                assert_eq!(button.is_some(), enabled, "readonly={readonly}");
                if let Some(b) = button {
                    headless
                        .simulate_click(point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5)));
                    platform.run_until_parked();
                }
            }
            app.update(|cx| {
                win.update(cx, |shell, _, cx| {
                    let payload = shell.take_native_export().unwrap();
                    assert_eq!(payload.filename, name);
                    assert_eq!(payload.bytes, bytes);
                    if hidden {
                        shell.page_editor().unwrap().clone().update(cx, |view, _| {
                            view.invalidate_download_feedback();
                        });
                    }
                    shell.finish_native_export(payload.generation, outcome, cx);
                    shell.finish_native_export(payload.generation, Failed, cx);
                })
                .unwrap()
            });
            platform.run_until_parked();
            headless.request_frame();
            app.update(|cx| {
                win.update(cx, |shell, window, cx| {
                    let view = shell.page_editor().unwrap().read(cx);
                    assert_eq!(view.overlays().context_toast_message(), expected);
                    assert!(shell.state.export.message.is_none());
                    if !hidden && let Some(dir) = std::env::var_os("MOBILE_DOWNLOAD_EVIDENCE") {
                        let name = format!("{kind}-{outcome:?}-readonly-{readonly}.png");
                        window
                            .render_to_image()
                            .unwrap()
                            .save(std::path::PathBuf::from(dir).join(name))
                            .unwrap();
                    }
                    assert_eq!(
                        view.document()
                            .workspace
                            .page("doc-arch")
                            .unwrap()
                            .encode_update_v1()
                            .unwrap(),
                        before
                    );
                })
                .unwrap()
            });
        }
    }

    #[test]
    fn finish_native_export_dismissed_clears_busy_without_share_failed_error() {
        use ui::{
            AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions,
            point, size,
        };

        let platform = HeadlessPlatform::new(390, 844, 2.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_mobile_fonts(cx).expect("fonts");
        });
        let win = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut state = crate::seed_showcase_state(
                            Locale::En,
                            ui_tokens::ThemeMode::Light,
                            "2026-11-28",
                        );
                        state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                        state.active_sheet = MobileSheet::Export;
                        let mut shell = MobileShellView::new(state, cx);
                        shell.enable_native_export(true);
                        shell
                    })
                },
            )
            .expect("window")
        });

        app.update(|cx| {
            win.update(cx, |shell, _, cx| {
                let scope = shell.export_scope().expect("export scope");
                let gen_dismissed = shell.state.export.start(scope.clone()).expect("start");
                assert!(shell.state.export.busy());
                shell.finish_native_export(gen_dismissed, ExportOutcome::Dismissed, cx);
                assert!(!shell.state.export.busy());
                assert!(
                    shell.state.export.message.is_none(),
                    "Dismissed share sheet must not report ExportError::ShareFailed"
                );
                assert_eq!(shell.state.active_sheet, MobileSheet::Export);

                let gen_failed = shell.state.export.start(scope.clone()).expect("start");
                shell.finish_native_export(gen_failed, ExportOutcome::Failed, cx);
                assert!(matches!(
                    shell.state.export.message,
                    Some(ExportError::ShareFailed)
                ));

                let gen_done = shell.state.export.start(scope).expect("start");
                shell.finish_native_export(gen_done, ExportOutcome::Completed, cx);
                assert_eq!(shell.state.active_sheet, MobileSheet::None);
            })
            .unwrap()
        });
    }
}
