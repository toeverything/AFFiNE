use std::rc::Rc;

use ui::{AnyElement, Context, InteractiveElement, ParentElement, Styled, Window, div, px};
use ui_tokens::icons;

use crate::{
    DesktopFlexExt,
    import_export::{ImportFormat, SourceFile, choose_files, show_error},
    sidebar::close_drawer,
};

use super::{
    ControlId, DesktopPalette, DesktopShellView, DocTarget, HeaderOverlay, OverlayKind, button,
    center_dialog, glyph, icon_button,
};

pub(super) struct ImportDialog {
    ticket: Rc<()>,
    busy: bool,
}

impl DesktopShellView {
    pub(crate) fn show_doc_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.store.is_readonly_sqlite() {
            return;
        }
        let pane = self.state.split.active();
        let target = DocTarget {
            workspace: self.state.store.active_workspace().id.clone(),
            pane: pane.id,
            tab: pane.active_tab().id,
            doc: pane.active_route().doc_id().unwrap_or_default().to_owned(),
        };
        self.state.sidebar.dismiss_popups();
        close_drawer(&mut self.state.sidebar, window);
        self.show_header_overlay(
            HeaderOverlay {
                target,
                kind: OverlayKind::Import(ImportDialog {
                    ticket: Rc::new(()),
                    busy: false,
                }),
            },
            window,
            cx,
        );
    }
}

pub(super) fn render(
    state: &ImportDialog,
    shell: &DesktopShellView,
    (width, height): (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let copy = crate::i18n::import_dialog(&shell.state.display_language);
    let archives = crate::i18n::shell_surfaces(&shell.state.display_language);
    let card_width = (width - 32.0).clamp(0.0, 480.0);
    let options = [
        (
            ImportFormat::Markdown,
            "desktop.header.import.markdown",
            copy.markdown,
            icons::EXPORT_TO_MARKDOWN,
        ),
        (
            ImportFormat::Html,
            "desktop.header.import.html",
            copy.html,
            icons::EXPORT_TO_HTML,
        ),
        (
            ImportFormat::Snapshot,
            "desktop.header.import.snapshot",
            copy.snapshot,
            icons::PAGE,
        ),
        (
            ImportFormat::Snapshot,
            "desktop.header.import.notion",
            archives.notion,
            icons::IMPORT,
        ),
        (
            ImportFormat::Snapshot,
            "desktop.header.import.markdown_zip",
            archives.markdown_zip,
            icons::EXPORT_TO_MARKDOWN,
        ),
    ];
    let mut card = div()
        .id("desktop.header.import")
        .snapshot(
            ui::snap_id!("desktop.header.import"),
            Some("desktop.shell.root"),
        )
        .track_focus(&shell.header_focus)
        .w(px(card_width))
        .flex()
        .flex_col()
        .gap(px(12.0))
        .px(px(24.0))
        .py(px(20.0))
        .rounded(px(12.0))
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(
            shell.state.theme,
            "--affine-popover-shadow",
        ))
        .text_color(palette.text_primary)
        .occlude()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(18.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .child(copy.title)
                .child(icon_button(
                    "desktop.header.import.close",
                    icons::CLOSE.svg.as_bytes(),
                    false,
                    palette,
                    cx.listener(|shell, _, window, cx| shell.close_header_overlay(window, cx)),
                )),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .children(options.into_iter().enumerate().map(
                    |(index, (format, id, label, icon))| {
                        button(
                            ControlId::new(("import-format", index), ui::snap_id!("{id}")),
                            state.busy,
                            palette,
                            cx.listener(move |shell, _, window, cx| {
                                pick(shell, format, label, window, cx);
                            }),
                        )
                        .snapshot_text(label)
                        .w_full()
                        .min_w_0()
                        .h(px(48.0))
                        .px(px(12.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.bg_surface)
                        .text_size(px(14.0))
                        .child(
                            div()
                                .flex()
                                .w_full()
                                .items_center()
                                .gap(px(8.0))
                                .child(glyph(icon.svg.as_bytes(), palette.text_primary))
                                .child(div().min_w_0().truncate().child(label)),
                        )
                    },
                )),
        );
    card.style().max_size.height = Some(px((height - 32.0).max(0.0)).into());
    card.style().overflow.y = Some(ui::Overflow::Scroll);
    center_dialog(card, palette, cx)
}

fn pick(
    shell: &mut DesktopShellView,
    format: ImportFormat,
    label: &'static str,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let Some(overlay) = &mut shell.header_overlay else {
        return;
    };
    let OverlayKind::Import(state) = &mut overlay.kind else {
        return;
    };
    if state.busy || shell.state.store.is_readonly_sqlite() {
        return;
    }
    state.busy = true;
    let ticket = state.ticket.clone();
    let workspace = overlay.target.workspace.clone();
    let view = cx.weak_entity();
    cx.notify();
    let complete =
        move |outcome: anyhow::Result<Vec<SourceFile>>, window: &mut Window, cx: &mut ui::App| {
            let _ = view.update(cx, |shell, cx| {
                let Some(overlay) = &mut shell.header_overlay else {
                    return;
                };
                let OverlayKind::Import(state) = &mut overlay.kind else {
                    return;
                };
                if !Rc::ptr_eq(&state.ticket, &ticket)
                    || shell.state.store.active_workspace().id != workspace
                    || shell.state.store.is_readonly_sqlite()
                {
                    return;
                }
                state.busy = false;
                cx.notify();
                let files = match outcome {
                    Ok(files) if files.is_empty() => return,
                    Ok(files) => files,
                    Err(error) => {
                        let copy = crate::i18n::shell_surfaces(&shell.state.display_language);
                        show_error(copy.import_failed, error, window, cx);
                        return;
                    }
                };
                complete_import(shell, format, files, window, cx);
            });
        };
    #[cfg(not(target_arch = "wasm32"))]
    choose_files(format, label, window, cx, complete);
    #[cfg(target_arch = "wasm32")]
    {
        let _ = label;
        choose_files(format, window, cx, complete);
    }
}

pub(super) fn complete_import(
    shell: &mut DesktopShellView,
    format: ImportFormat,
    files: Vec<SourceFile>,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let copy = crate::i18n::shell_surfaces(&shell.state.display_language);
    if let Err(error) = shell.check_import_workspace() {
        show_error(copy.import_failed, error, window, cx);
        return;
    }
    shell.sync_editors(cx);
    let now_ms = shell.state.logical_clock_ms.saturating_add(10);
    let mut first = None;
    let mut errors = Vec::new();
    let local = shell.local.as_ref().map(|local| local.workspaces.clone());
    for file in files {
        let name = file.name.clone();
        match shell.install_import(format, file, now_ms, local.as_deref()) {
            Ok(id) => {
                first.get_or_insert(id);
            }
            Err(error) => errors.push(format!("{name}: {error:#}")),
        }
    }
    if let Some(first) = first {
        shell.state.logical_clock_ms = now_ms;
        shell.state.open_doc_in_active_pane(&first);
        shell.close_header_overlay(window, cx);
        shell.flush_persistence();
    }
    if !errors.is_empty() {
        show_error(
            copy.import_failed,
            anyhow::anyhow!(errors.join("\n")),
            window,
            cx,
        );
    }
}
