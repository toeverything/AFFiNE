use affine_i18n::Key;
use ui::{
    App, Context, Div, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use crate::{
    DesktopFlexExt,
    import_export::{ExportFormat, deliver, export},
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement, TriggerBounds, trigger_probe},
    widgets::menu_item::{
        MENU_GAP, MenuRowKind, menu_divider, menu_label, menu_submenu_arrow, menu_surface,
    },
};

use super::{
    ControlId, DesktopPalette, DesktopShellView, DocTarget, OverlayKind, OverlayScroll,
    ShareOverlayBounds, button, glyph, menu_item,
};

pub(super) struct ExportSubmenu {
    scroll: OverlayScroll,
}

const ACTIONS: &[(ExportFormat, &str, icons::IconDef)] = &[
    (ExportFormat::Html, "html", icons::EXPORT_TO_HTML),
    (ExportFormat::Png, "png", icons::EXPORT_TO_PNG),
    (
        ExportFormat::Markdown,
        "markdown",
        icons::EXPORT_TO_MARKDOWN,
    ),
    (
        ExportFormat::CopyMarkdown,
        "copy_markdown",
        icons::EXPORT_TO_MARKDOWN,
    ),
    (ExportFormat::Pdf, "pdf", icons::PRINTER),
    (ExportFormat::Snapshot, "snapshot", icons::PAGE),
    (ExportFormat::Print, "print", icons::PRINTER),
];

fn action_label(format: ExportFormat, locale: Locale) -> &'static str {
    match format {
        ExportFormat::Html => Key::DocExportExportToHtml.t(locale),
        ExportFormat::Png => Key::DocExportExportToPng.t(locale),
        ExportFormat::Markdown => Key::DocExportExportToMarkdown.t(locale),
        ExportFormat::CopyMarkdown => Key::DocExportCopyAsMarkdown.t(locale),
        ExportFormat::Pdf => Key::DocExportExportToPdf.t(locale),
        ExportFormat::Snapshot => Key::DocExportExportToSnapshot.t(locale),
        ExportFormat::Print => Key::DocExportPrint.t(locale),
    }
}

fn available(
    is_page: bool,
    locale: Locale,
) -> impl Iterator<Item = (ExportFormat, &'static str, &'static str, icons::IconDef)> {
    ACTIONS
        .iter()
        .copied()
        .filter(move |(format, ..)| match format {
            ExportFormat::Png | ExportFormat::Pdf | ExportFormat::Print => is_page,
            _ => true,
        })
        .map(move |(format, id, icon)| (format, id, action_label(format, locale), icon))
}

/// The `Export` row of the `More` menu. It writes its bounds to `bounds`, which anchors the
/// export submenu.
pub(super) fn trigger(
    bounds: TriggerBounds,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement {
    ui::ViewElement::new(ExportTrigger {
        shell: cx.entity(),
        bounds,
        palette,
    })
}

struct ExportTrigger {
    shell: Entity<DesktopShellView>,
    bounds: TriggerBounds,
    palette: DesktopPalette,
}

impl RenderOnce for ExportTrigger {
    fn render(self, _window: &mut Window, app: &mut App) -> impl IntoElement {
        let locale = self.shell.read(app).state.locale();
        let click_shell = self.shell.downgrade();
        let hover_shell = self.shell.downgrade();
        let mut row = menu_item(
            "desktop.header.menu.export",
            Key::DocExportExport.t(locale),
            icons::EXPORT,
            MenuRowKind::Normal,
            self.palette,
            move |_, _, app| {
                let _ = click_shell.update(app, open_submenu);
            },
        )
        .relative()
        .child(menu_submenu_arrow(self.palette))
        .child(trigger_probe(self.bounds));
        row.interactivity().on_hover(move |hovered, _, app| {
            if *hovered {
                let _ = hover_shell.update(app, open_submenu);
            }
        });
        row
    }
}

fn open_submenu(shell: &mut DesktopShellView, cx: &mut Context<DesktopShellView>) {
    if let Some(overlay) = &mut shell.header_overlay
        && let OverlayKind::Menu { export, .. } = &mut overlay.kind
        && export.is_none()
    {
        *export = Some(ExportSubmenu {
            scroll: OverlayScroll::default(),
        });
        cx.notify();
    }
}

/// The export submenu beside the `Export` row at `row`. It opens on the right of the menu, or on
/// the left when the window has no room on the right, and follows the row on each frame.
pub(super) fn submenu(
    target: &DocTarget,
    row: TriggerBounds,
    submenu: &ExportSubmenu,
    is_page: bool,
    palette: DesktopPalette,
    theme: ThemeMode,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement {
    let panel = menu_surface("export-submenu", theme, palette)
        .snapshot(
            ui::snap_id!("desktop.header.export"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
        .overflow_hidden()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .child(scroll_rows(
            "desktop.header.export.scroll",
            &submenu.scroll,
            target,
            is_page,
            false,
            palette,
            cx,
        ));
    let shell = cx.entity();
    // A row that the menu scrolls out of view closes the submenu and leaves the menu open. The
    // submenu opens again only on a new hover or click on the row.
    AnchoredOverlay::for_trigger(row, OverlayPlacement::Submenu, panel)
        .margin(px(8.0))
        .priority(1)
        .on_missing_trigger(move |window, app| {
            let shell = shell.clone();
            window.defer(app, move |_, app| {
                shell.update(app, |shell, cx| {
                    if let Some(overlay) = &mut shell.header_overlay
                        && let OverlayKind::Menu { export, .. } = &mut overlay.kind
                        && export.take().is_some()
                    {
                        cx.notify();
                    }
                });
            });
        })
}

pub(super) fn share_tabs(
    export_selected: bool,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement {
    ui::ViewElement::new(ShareTabs {
        shell: cx.entity(),
        export_selected,
        palette,
    })
}

struct ShareTabs {
    shell: Entity<DesktopShellView>,
    export_selected: bool,
    palette: DesktopPalette,
}

impl RenderOnce for ShareTabs {
    fn render(self, _window: &mut Window, app: &mut App) -> impl IntoElement {
        let (locale, sharing_disabled) = {
            let shell = self.shell.read(app);
            (shell.state.locale(), shell.workspace_sharing_disabled())
        };
        let palette = self.palette;
        let export_selected = self.export_selected;
        div()
            .flex()
            .gap(px(12.0))
            .h(px(28.0))
            .flex_shrink(0.0)
            .border_b_1()
            .border_color(palette.border)
            .children(
                [
                    (
                        "desktop.header.share.tab_share",
                        Key::DocExportShare.t(locale),
                        false,
                    ),
                    (
                        "desktop.header.share.tab_export",
                        Key::DocExportExport.t(locale),
                        true,
                    ),
                ]
                .map(|(id, label, export)| {
                    let disabled = !export && sharing_disabled;
                    let active = !disabled && export == export_selected;
                    let tab_shell = self.shell.downgrade();
                    div()
                        .id(id)
                        .snapshot(
                            ui::snap_id!("{id}"),
                            Some(ui::snap_id!("desktop.header.share")),
                        )
                        .snapshot_text(label)
                        .h_full()
                        .px(px(4.0))
                        .pb(px(6.0))
                        .flex()
                        .items_center()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if active {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        })
                        .when(disabled, |tab| tab.opacity(0.45).cursor_default())
                        .border_b(px(2.0))
                        .border_color(if active {
                            palette.accent
                        } else {
                            ui::transparent_black()
                        })
                        .when(!disabled, |tab| {
                            tab.tab_index(0)
                                .cursor_pointer()
                                .hover(move |style| style.text_color(palette.text_primary))
                                .on_click(move |_, _, app| {
                                    let _ = tab_shell.update(app, |shell, cx| {
                                        if !export && shell.workspace_sharing_disabled() {
                                            return;
                                        }
                                        if let Some(overlay) = &mut shell.header_overlay {
                                            overlay.kind = if export {
                                                OverlayKind::ShareExport(OverlayScroll::default())
                                            } else {
                                                OverlayKind::Share {
                                                    choices: false,
                                                    copied: false,
                                                    picking_server: false,
                                                    bounds: ShareOverlayBounds::default(),
                                                }
                                            };
                                            cx.notify();
                                        }
                                    });
                                })
                        })
                        .child(label)
                }),
            )
    }
}

pub(super) fn share_panel(
    target: &DocTarget,
    scroll: &OverlayScroll,
    is_page: bool,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .flex_1()
        .min_h(px(0.0))
        .child(ui::ViewElement::new(ExportDescription {
            shell: cx.entity(),
            palette,
        }))
        .child(scroll_rows(
            "desktop.header.share.export_scroll",
            scroll,
            target,
            is_page,
            true,
            palette,
            cx,
        ))
}

struct ExportDescription {
    shell: Entity<DesktopShellView>,
    palette: DesktopPalette,
}

impl RenderOnce for ExportDescription {
    fn render(self, _window: &mut Window, app: &mut App) -> impl IntoElement {
        let locale = self.shell.read(app).state.locale();
        div()
            .id("desktop.header.share.export_desc")
            .snapshot(
                ui::snap_id!("desktop.header.share.export_desc"),
                Some(ui::snap_id!("desktop.header.share")),
            )
            .snapshot_text(Key::DocExportShareViaExportDesc.t(locale))
            .flex_shrink(0.0)
            .px(px(6.0))
            .text_size(px(12.0))
            .line_height(px(20.0))
            .text_color(self.palette.text_secondary)
            .child(Key::DocExportShareViaExportDesc.t(locale))
    }
}

fn scroll_rows(
    id: &'static str,
    scroll: &OverlayScroll,
    target: &DocTarget,
    is_page: bool,
    share_tab: bool,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement {
    let rows = rows_for(target, is_page, share_tab, palette, cx);
    scroll
        .viewport(rows, cx.entity_id())
        .id(id)
        .snapshot(ui::snap_id!("{id}"), None)
        .flex_1()
}

fn rows_for(
    target: &DocTarget,
    is_page: bool,
    share_tab: bool,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_shrink(0.0)
        .child(ui::ViewElement::new(ExportRows {
            shell: cx.entity(),
            target: target.clone(),
            is_page,
            share_tab,
            palette,
        }))
}

struct ExportRows {
    shell: Entity<DesktopShellView>,
    target: DocTarget,
    is_page: bool,
    share_tab: bool,
    palette: DesktopPalette,
}

impl RenderOnce for ExportRows {
    fn render(self, _window: &mut Window, app: &mut App) -> impl IntoElement {
        let locale = self.shell.read(app).state.locale();
        let palette = self.palette;
        let share_tab = self.share_tab;
        div()
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .when(!share_tab, |rows| rows.gap(px(MENU_GAP)))
            .children(
                available(self.is_page, locale).flat_map(|(format, id, label, icon)| {
                    let target = self.target.clone();
                    let row_shell = self.shell.downgrade();
                    let separator = (format == ExportFormat::Print).then(|| {
                        if share_tab {
                            div()
                                .id("desktop.header.share.print_desc")
                                .snapshot(
                                    ui::snap_id!("desktop.header.share.print_desc"),
                                    Some(ui::snap_id!("desktop.header.share.export_scroll")),
                                )
                                .snapshot_text(Key::DocExportShareViaPrintDesc.t(locale))
                                .px(px(6.0))
                                .pt(px(8.0))
                                .pb(px(4.0))
                                .flex_shrink(0.0)
                                .text_size(px(12.0))
                                .line_height(px(20.0))
                                .text_color(palette.text_secondary)
                                .child(Key::DocExportShareViaPrintDesc.t(locale))
                                .into_any_element()
                        } else {
                            menu_divider(palette).into_any_element()
                        }
                    });
                    let control = ControlId::new(id, ui::snap_id!("desktop.header.export.{id}"));
                    let export = move |_: &ui::ClickEvent, window: &mut Window, app: &mut App| {
                        let _ = row_shell
                            .update(app, |shell, cx| run(format, &target, shell, window, cx));
                    };
                    let row = if share_tab {
                        // The share card gives its rows a size of their own.
                        button(control, false, palette, export)
                            .snapshot_text(label)
                            .px(px(8.0))
                            .text_size(px(14.0))
                            .text_color(palette.text_primary)
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(glyph(icon.svg.as_bytes(), palette.text_primary))
                                    .child(menu_label(label)),
                            )
                    } else {
                        menu_item(control, label, icon, MenuRowKind::Normal, palette, export)
                    }
                    .into_any_element();
                    separator.into_iter().chain([row])
                }),
            )
    }
}

impl DesktopShellView {
    /// Export the document of the active pane as the export submenu does.
    pub(crate) fn export_active_doc(
        &mut self,
        format: ExportFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.state.split.active();
        let Some(doc) = pane.active_route().doc_id() else {
            return;
        };
        let target = DocTarget {
            workspace: self.state.store.active_workspace().id.clone(),
            pane: pane.id,
            tab: pane.active_tab().id,
            doc: doc.to_owned(),
        };
        run(format, &target, self, window, cx);
    }
}

fn notify_export_outcome(shell: ui::WeakEntity<DesktopShellView>, succeeded: bool, app: &mut App) {
    app.defer(move |app| {
        let _ = shell.update(app, |shell, cx| {
            if succeeded {
                shell.notify_export_success(cx);
            } else {
                shell.notify_export_error(cx);
            }
        });
    });
}

fn run(
    format: ExportFormat,
    target: &DocTarget,
    shell: &mut DesktopShellView,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    if !workspace_export_allowed(shell, target)
        || !shell.state.is_openable_doc(&target.doc)
        || !target.activate(shell)
    {
        shell.close_header_overlay(window, cx);
        return;
    }
    let notify_shell = cx.weak_entity();
    let on_export_outcome = move |succeeded: bool, app: &mut App| {
        notify_export_outcome(notify_shell, succeeded, app);
    };
    #[cfg(not(target_arch = "wasm32"))]
    if matches!(format, ExportFormat::Png | ExportFormat::Pdf) {
        shell.close_header_overlay(window, cx);
        let editor = shell.editor_host.pane_entity(target.pane);
        let entry = shell.state.store.get_doc(&target.doc);
        let (Some(editor), Some(entry)) = (editor, entry) else {
            shell.notify_export_error(cx);
            return;
        };
        if !entry.is_hydrated() || editor.read(cx).active_doc_id() != Some(target.doc.as_str()) {
            shell.notify_export_error(cx);
            return;
        }
        let weak_shell = cx.entity().downgrade();
        let current_target = target.clone();
        let can_export = move |app: &App| {
            weak_shell.upgrade().is_some_and(|entity| {
                let shell = entity.read(app);
                workspace_export_allowed(shell, &current_target)
                    && current_target.pane_index(shell).is_some()
                    && shell.state.is_openable_doc(&current_target.doc)
                    && shell
                        .editor_host
                        .pane_entity(current_target.pane)
                        .is_some_and(|editor| {
                            editor.read(app).active_doc_id() == Some(current_target.doc.as_str())
                        })
            })
        };
        return crate::import_export::deliver_visual(
            format,
            &entry.meta.title,
            editor,
            can_export,
            on_export_outcome,
            window,
            cx,
        );
    }
    shell.sync_editors(cx);
    if shell.state.store.ensure_doc_hydrated(&target.doc) != Ok(true) {
        shell.close_header_overlay(window, cx);
        shell.notify_export_error(cx);
        return;
    }
    if format != ExportFormat::Snapshot {
        use blocksuite_playground_doc::read::BlockContent;
        let child_docs: Vec<_> = shell
            .state
            .store
            .get_doc(&target.doc)
            .and_then(|entry| entry.snapshot().root.as_ref())
            .into_iter()
            .flat_map(|root| root.walk())
            .filter_map(|block| match &block.content {
                BlockContent::EmbedSyncedDoc { page_id, .. } if page_id != &target.doc => {
                    Some(page_id.clone())
                }
                _ => None,
            })
            .collect();
        for child in child_docs {
            let _ = shell.state.store.ensure_doc_hydrated(&child);
        }
    }
    let Some(entry) = shell.state.store.get_doc(&target.doc) else {
        return;
    };
    let origin = shell
        .editor_host
        .workspace_origins
        .get(&target.workspace)
        .cloned()
        .unwrap_or_else(playground::default_block_link_origin);
    let editor = shell.editor_host.pane_entity(target.pane);
    let blobs = editor
        .as_ref()
        .map(|entity| &entity.read(cx).document().blobs);
    let file = export(
        entry,
        format,
        &shell.state.store,
        &origin,
        &target.workspace,
        blobs,
    );
    shell.close_header_overlay(window, cx);
    match file {
        Ok(file) if format == ExportFormat::CopyMarkdown => match String::from_utf8(file.bytes) {
            Ok(text) => {
                cx.write_to_clipboard(ui::ClipboardItem::new_string(text));
                shell.notify_export_copied_markdown(cx);
            }
            Err(_) => {
                shell.notify_export_error(cx);
            }
        },
        Ok(file) => deliver(format, file, on_export_outcome, window, cx),
        Err(_) => {
            shell.notify_export_error(cx);
        }
    }
}

fn workspace_export_allowed(shell: &DesktopShellView, target: &DocTarget) -> bool {
    shell.workspace_export_allowed(&target.workspace)
}

impl DesktopShellView {
    pub(crate) fn workspace_export_allowed(&self, workspace_id: &str) -> bool {
        use affine_client::auth::AccountAccess;
        match self.cloud.active_access(workspace_id) {
            Some(AccountAccess::Sealed | AccountAccess::SignedOut) => false,
            #[cfg(not(target_arch = "wasm32"))]
            Some(AccountAccess::VaultLocked) => false,
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_menu_matches_web_items_and_icons() {
        let en = Locale::En;
        for is_page in [true, false] {
            let items: Vec<_> = available(is_page, en)
                .map(|(_, id, label, icon)| (id, label, icon.name))
                .collect();
            let expected: Vec<_> = [
                ("html", "Export to HTML", "ExportToHtmlIcon", true),
                ("png", "Export to PNG", "ExportToPngIcon", is_page),
                (
                    "markdown",
                    "Export to Markdown",
                    "ExportToMarkdownIcon",
                    true,
                ),
                (
                    "copy_markdown",
                    "Copy as Markdown",
                    "ExportToMarkdownIcon",
                    true,
                ),
                ("pdf", "Export to PDF", "PrinterIcon", is_page),
                ("snapshot", "Export to Snapshot", "PageIcon", true),
                ("print", "Print", "PrinterIcon", is_page),
            ]
            .into_iter()
            .filter(|item| item.3)
            .map(|(id, label, icon, _)| (id, label, icon))
            .collect();
            assert_eq!(items, expected);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_export_menu_can_cancel_without_changing_the_document() -> anyhow::Result<()> {
        use anyhow::Context as _;
        use ui::point;

        let evidence = std::env::var_os("AFFINE_EXPORT_MENU_EVIDENCE");
        for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let state = crate::DesktopAppState::seed_showcase(theme, "2026-12-07");
            let (platform, app, handle, window) =
                crate::editor_host::tests::open_test_shell(state, 1280, 800);
            let frame = || {
                window.request_frame();
                platform.run_until_parked();
            };
            let click = |id: &str| -> anyhow::Result<()> {
                let bounds = app
                    .update(|app| {
                        handle.update(app, |_, window, _| {
                            window
                                .frame_snapshot()
                                .elements
                                .get(id)
                                .map(|row| row.bounds)
                        })
                    })?
                    .with_context(|| format!("Find {id}."))?;
                window.simulate_click(point(
                    px(bounds.x + bounds.width / 2.0),
                    px(bounds.y + bounds.height / 2.0),
                ));
                frame();
                Ok(())
            };
            frame();
            click("desktop.topbar.more")?;
            click("desktop.header.menu.export")?;
            if let Some(dir) = &evidence {
                let image =
                    app.update(|app| handle.update(app, |_, window, _| window.render_to_image()))??;
                assert_eq!(image.dimensions(), (1280, 800));
                image.save(std::path::Path::new(dir).join(format!("export-menu-{name}.png")))?;
            }
            let state = || {
                app.update(|app| {
                    handle.update(app, |shell, _, cx| {
                        let pane = shell.state().split.active();
                        let editor = shell.editor_host().pane_entity(pane.id).context("Pane")?;
                        Ok::<_, anyhow::Error>((
                            editor.read(cx).doc_rev(),
                            editor.read(cx).scroll_offset(),
                        ))
                    })
                })
            };
            let before = state()??;
            click("desktop.header.export.png")?;
            assert_eq!(state()??, before);
            assert!(
                app.update(|app| handle.update(app, |shell, _, _| shell.header_overlay.is_none()))?
            );
        }
        Ok(())
    }
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_png_and_pdf_actions_reject_a_trashed_document_before_activating_its_pane()
    -> anyhow::Result<()> {
        use crate::workbench::topbar::menu::HeaderOverlay;
        use crate::{DesktopAppState, DocViewMode, editor_host::tests::open_test_shell};
        use anyhow::Context as _;

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
        state.open_doc_in_split_with_mode("doc-board".into(), DocViewMode::Edgeless);
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        platform.run_until_parked();
        app.update(|app| {
            handle.update(app, |shell, window, cx| {
                let doc = "doc-board";
                let pane = shell.state.split.panes.get(1).context("Second pane")?;
                let target = DocTarget {
                    doc: doc.into(),
                    workspace: shell.state.store.active_workspace().id.clone(),
                    pane: pane.id,
                    tab: pane.active_tab().id,
                };
                assert_eq!(target.pane_index(shell), Some(1));
                shell.state.split.focus_pane(0);
                shell
                    .state
                    .store
                    .docs
                    .get_mut(doc)
                    .context("Board")?
                    .meta
                    .trashed = true;

                for format in [ExportFormat::Png, ExportFormat::Pdf] {
                    shell.show_header_overlay(HeaderOverlay::share(target.clone()), window, cx);
                    assert!(shell.header_overlay.is_some());
                    run(format, &target, shell, window, cx);
                    assert_eq!(shell.state.split.active_pane, 0);
                    assert!(shell.header_overlay.is_none());
                }
                Ok::<_, anyhow::Error>(())
            })
        })?
    }

    #[test]
    fn sync_export_outcome_inside_shell_update_defers_without_panic() -> anyhow::Result<()> {
        use crate::{DesktopAppState, editor_host::tests::open_test_shell, motion::MotionPolicy};
        use ui_kit::notification::Tone;

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        for (succeeded, expected_tone, expected_title) in [
            (true, Tone::Success, "Exported successfully"),
            (
                false,
                Tone::Error,
                "Export failed due to an unexpected error",
            ),
        ] {
            app.update(|app| {
                handle.update(app, |_, _, cx| {
                    notify_export_outcome(cx.weak_entity(), succeeded, cx);
                })
            })?;
            window.request_frame();
            platform.run_until_parked();
            app.update(|app| {
                handle.update(app, |shell, _, cx| {
                    let entries = shell
                        .notification_state()
                        .entries(crate::motion::now_ms(cx), MotionPolicy::INSTANT);
                    assert_eq!(entries[0].notification.tone, expected_tone);
                    assert_eq!(entries[0].notification.title.as_ref(), expected_title);
                })
            })?;
        }
        Ok(())
    }
}
