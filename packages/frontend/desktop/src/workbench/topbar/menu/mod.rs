mod export_menu;
mod import_dialog;
mod share_publish;
mod trash_confirm;

use affine_store::directory::DocMode;
use ui::{
    AnyElement, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::{
    DesktopFlexExt, split_view::DocViewMode, state::DocInspectorTab,
    views_extra::render_doc_info_body,
};

use ui_tokens::icons;

use super::{
    ControlId, DesktopPalette, DesktopShellView, DocTarget, SPLIT_BREAKPOINT, backdrop, button,
    doc_link::{ShareUrlBase, build_share_doc_url},
    glyph, icon_button,
};

use trash_confirm::{OverlayScroll, TrashConfirm, center_dialog};

pub(in crate::workbench) struct HeaderOverlay {
    target: DocTarget,
    kind: OverlayKind,
}

enum OverlayKind {
    Menu {
        right: f32,
        top: f32,
        show_share: bool,
        scroll: OverlayScroll,
        export: Option<export_menu::ExportSubmenu>,
    },
    Trash(TrashConfirm),
    Info,
    Import(import_dialog::ImportDialog),
    ShareExport(OverlayScroll),
    Share {
        choices: bool,
        copied: bool,
    },
}

impl HeaderOverlay {
    pub(super) fn menu(target: DocTarget, right: f32, top: f32, show_share: bool) -> Self {
        Self {
            target,
            kind: OverlayKind::Menu {
                right,
                top,
                show_share,
                scroll: OverlayScroll::default(),
                export: None,
            },
        }
    }

    pub(super) fn info(target: DocTarget) -> Self {
        Self {
            target,
            kind: OverlayKind::Info,
        }
    }

    fn is_current(&self, shell: &DesktopShellView) -> bool {
        match self.kind {
            OverlayKind::Info | OverlayKind::Trash(_) => {
                shell.state.store.active_workspace().id == self.target.workspace
                    && shell.state.is_openable_doc(&self.target.doc)
            }
            OverlayKind::Import(_) => {
                shell.state.store.active_workspace().id == self.target.workspace
            }
            OverlayKind::Menu { .. } | OverlayKind::Share { .. } | OverlayKind::ShareExport(_) => {
                self.target.pane_index(shell).is_some()
            }
        }
    }

    pub(super) fn share(target: DocTarget) -> Self {
        Self {
            target,
            kind: OverlayKind::Share {
                choices: false,
                copied: false,
            },
        }
    }
}

impl DesktopShellView {
    pub(crate) fn show_sidebar_doc_dialog(
        &mut self,
        doc: &str,
        trash: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.state.is_openable_doc(doc) || (trash && self.state.store.is_readonly_sqlite()) {
            return;
        }
        let pane = self.state.split.active();
        let target = DocTarget {
            workspace: self.state.store.active_workspace().id.clone(),
            pane: pane.id,
            tab: pane.active_tab().id,
            doc: doc.to_owned(),
        };
        let overlay = if trash {
            HeaderOverlay::trash(target, cx)
        } else {
            HeaderOverlay::info(target)
        };
        self.show_header_overlay(overlay, window, cx);
    }

    pub(in crate::workbench) fn drop_stale_header_controls(&mut self, cx: &mut Context<Self>) {
        if self
            .header_overlay
            .as_ref()
            .is_some_and(|overlay| !overlay.is_current(self))
        {
            self.header_overlay = None;
        }
        if self
            .title_edit
            .as_ref()
            .is_some_and(|edit| edit.target.pane_index(self).is_none())
        {
            self.finish_title_edit(true, cx);
        }
    }

    pub(super) fn show_header_overlay(
        &mut self,
        overlay: HeaderOverlay,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(overlay.kind, OverlayKind::Menu { .. })
            && !self.state.is_openable_doc(&overlay.target.doc)
        {
            return;
        }
        self.finish_title_edit(true, cx);
        let share_doc =
            matches!(overlay.kind, OverlayKind::Share { .. }).then(|| overlay.target.doc.clone());
        self.header_overlay = Some(overlay);
        self.update_shell_focus(Some(self.header_focus.clone()), window, cx);
        if let Some(doc_id) = share_doc {
            self.load_doc_share_state(&doc_id, cx);
        }
        cx.notify();
    }

    pub fn close_header_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.header_overlay.take().is_some() {
            self.update_shell_focus(None, window, cx);
            cx.notify();
        }
    }
}

#[derive(Clone, Copy)]
enum MenuAction {
    Rename,
    SwitchMode(DocMode, DocViewMode),
    NewTab,
    Outline,
    Frames,
    Favorite,
    Info,
    Split,
    Duplicate,
    Import,
    Export,
    History,
    Trash,
    Share,
}

impl MenuAction {
    fn edits_doc(self) -> bool {
        matches!(
            self,
            Self::Rename
                | Self::SwitchMode(..)
                | Self::Favorite
                | Self::Duplicate
                | Self::Import
                | Self::Trash
        )
    }
}

fn run_menu_action(
    action: MenuAction,
    target: &DocTarget,
    shell: &mut DesktopShellView,
    palette: DesktopPalette,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    if !target.activate(shell) || !shell.state.is_openable_doc(&target.doc) {
        shell.close_header_overlay(window, cx);
        return;
    }
    if shell.state.store.is_readonly_sqlite() && action.edits_doc() {
        return;
    }
    match action {
        MenuAction::Rename => {
            if let Some(entry) = shell.state.store.get_doc(&target.doc) {
                shell.begin_title_edit(
                    target.clone(),
                    entry.meta.title.clone(),
                    palette,
                    window,
                    cx,
                );
            }
            return;
        }
        MenuAction::SwitchMode(mode, view_mode) => {
            shell.sync_editors(cx);
            if shell.state.store.set_doc_default_mode(&target.doc, mode) {
                shell.state.split.active_mut().set_mode(view_mode);
                shell.flush_persistence();
            }
        }
        MenuAction::NewTab => {
            shell.sync_editors(cx);
            #[cfg(target_arch = "wasm32")]
            if shell.state.web_chrome {
                shell.save_local_workspaces();
                crate::wasm_entry::open_document_tab(
                    &build_share_doc_url(ShareUrlBase::Web(""), target, None),
                    "_blank",
                    "noopener",
                );
                shell.close_header_overlay(window, cx);
                return;
            }
            shell.state.open_header_doc_in_new_tab(&target.doc);
        }
        MenuAction::Import => {
            shell.show_doc_import(window, cx);
            return;
        }
        MenuAction::Export => return,
        MenuAction::Outline => {
            shell.state.inspector_tab = Some(DocInspectorTab::Outline);
        }
        MenuAction::Frames => {
            shell.state.inspector_tab = Some(DocInspectorTab::Frame);
        }
        MenuAction::Trash => {
            shell.show_header_overlay(HeaderOverlay::trash(target.clone(), cx), window, cx);
            return;
        }
        MenuAction::Info => {
            shell.show_header_overlay(HeaderOverlay::info(target.clone()), window, cx);
            return;
        }
        MenuAction::Share => {
            shell.show_header_overlay(HeaderOverlay::share(target.clone()), window, cx);
            return;
        }
        MenuAction::History => {
            shell.close_header_overlay(window, cx);
            shell.open_doc_history(&target.doc, cx);
            return;
        }
        MenuAction::Favorite => {
            shell.state.store.toggle_favorite(&target.doc);
        }
        MenuAction::Split if f32::from(window.viewport_size().width) >= SPLIT_BREAKPOINT => {
            shell.sync_editors(cx);
            let mode = shell.state.split.active().active_mode();
            shell
                .state
                .open_doc_in_split_with_mode(target.doc.clone(), mode);
        }
        MenuAction::Duplicate => {
            shell.sync_editors(cx);
            if let Some(copy) = shell.state.duplicate_header_doc(&target.doc) {
                shell.state.open_doc_in_active_pane(&copy);
            }
        }
        MenuAction::Split => {}
    }
    shell.close_header_overlay(window, cx);
}

pub(in crate::workbench) fn render_header_overlay(
    shell: &DesktopShellView,
    size: (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let overlay = shell.header_overlay.as_ref()?;
    if !overlay.is_current(shell) {
        return None;
    }
    if let OverlayKind::Import(ref state) = overlay.kind {
        return Some(import_dialog::render(state, shell, size, palette, cx));
    }
    let target = &overlay.target;
    let entry = shell.state.store.get_doc(&target.doc)?;
    let locked = shell.state.store.is_readonly_sqlite() || entry.meta.trashed;
    let (width, height) = size;
    if let OverlayKind::Menu {
        right,
        top,
        show_share,
        ref scroll,
        ref export,
    } = overlay.kind
    {
        if entry.meta.trashed {
            return None;
        }
        let is_page =
            shell.state.split.panes[target.pane_index(shell)?].active_mode() == DocViewMode::Page;
        let is_journal = entry.meta.journal_date.is_some();
        let (mode, view_mode, convert_label, convert_icon) = match entry.meta.default_mode {
            DocMode::Page => (
                DocMode::Edgeless,
                DocViewMode::Edgeless,
                "Convert to Edgeless",
                icons::EDGELESS,
            ),
            DocMode::Edgeless => (
                DocMode::Page,
                DocViewMode::Page,
                "Convert to Page",
                icons::PAGE,
            ),
        };
        let (favorite_label, favorite_icon) = if entry.meta.is_favorite {
            ("Remove from favorites", icons::FAVORITED)
        } else {
            ("Favorite", icons::FAVORITE)
        };
        use MenuAction::*;
        let row = |action, id, label, icon| Some((action, id, label, icon));
        let convert = SwitchMode(mode, view_mode);
        let groups: &[&[_]] = &[
            &[show_share.then_some((Share, "share", "Share", icons::SHARE))],
            &[
                (!is_journal).then_some((Rename, "rename", "Rename", icons::EDIT)),
                row(convert, "switch_mode", convert_label, convert_icon),
                row(Favorite, "favorite", favorite_label, favorite_icon),
            ],
            &[
                row(NewTab, "new_tab", "Open in new tab", icons::OPEN_IN_NEW),
                (width >= SPLIT_BREAKPOINT).then_some((
                    Split,
                    "split",
                    "Open in split view",
                    icons::SPLIT_VIEW,
                )),
            ],
            &[
                row(Info, "doc_info", "View info", icons::INFORMATION),
                (shell.active_cloud_workspace().is_some() && shell.collab.has_history_port)
                    .then_some((History, "history", "History", icons::HISTORY)),
                if is_page {
                    row(Outline, "toc", "View table of contents", icons::TOC)
                } else {
                    row(Frames, "frames", "View all frames", icons::FRAME)
                },
            ],
            &[
                (!is_journal).then_some((Duplicate, "duplicate", "Duplicate", icons::DUPLICATE)),
                row(Import, "import", "Import", icons::ARROW_DOWN_BIG_BOTTOM),
                row(Export, "export", "Export", icons::ARROW_UP_BIG_TOP),
            ],
            &[row(Trash, "trash", "Move to Trash", icons::DELETE)],
        ];
        let groups = groups
            .iter()
            .filter(|group| group.iter().any(Option::is_some));

        let menu_width = (width - 16.0).clamp(0.0, 228.0);
        let menu_height = 1.0
            + groups
                .clone()
                .map(|group| 9.0 + 32.0 * group.iter().flatten().count() as f32)
                .sum::<f32>();
        let top = top.min((height - menu_height - 8.0).max(8.0));
        let left = (right - menu_width).clamp(8.0, (width - menu_width - 8.0).max(8.0));
        let mut menu = div()
            .id("desktop.header.menu")
            .snapshot("desktop.header.menu", Some("desktop.shell.root"))
            .track_focus(&shell.header_focus)
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(menu_width))
            .flex()
            .flex_col()
            .p(px(4.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated)
            .shadow(crate::theme_shadow(
                shell.state.theme,
                "--affine-menu-shadow",
            ))
            .occlude();
        menu.style().max_size.height = Some(px((height - top - 8.0).max(0.0)).into());
        let mut rows = div().flex().flex_col();
        for (index, group) in groups.enumerate() {
            if index != 0 {
                rows = rows.child(
                    div()
                        .h(px(1.0))
                        .my(px(4.0))
                        .flex_shrink(0.0)
                        .bg(palette.border),
                );
            }
            for &(action, id, label, icon) in group.iter().flatten() {
                let disabled = (locked && action.edits_doc())
                    || (matches!(action, Duplicate) && !entry.is_hydrated());
                let color = if matches!(action, Trash) {
                    palette.danger
                } else {
                    palette.text_primary
                };
                if matches!(action, Export) {
                    rows = rows.child(export_menu::trigger(palette, cx));
                    continue;
                }
                let target = target.clone();
                let mut row = button(
                    ControlId::new(id, ui::snap_id!("desktop.header.menu.{id}")),
                    disabled,
                    palette,
                    cx.listener(move |shell, _, window, cx| {
                        run_menu_action(action, &target, shell, palette, window, cx);
                    }),
                )
                .snapshot_text(label)
                .px(px(8.0))
                .text_size(px(14.0))
                .text_color(color)
                .child(
                    div()
                        .flex()
                        .w_full()
                        .items_center()
                        .gap(px(8.0))
                        .child(glyph(icon.svg.as_bytes(), color))
                        .child(label),
                );
                row.interactivity()
                    .on_hover(cx.listener(|shell, hovered, _, cx| {
                        if *hovered
                            && let Some(overlay) = &mut shell.header_overlay
                            && let OverlayKind::Menu { export, .. } = &mut overlay.kind
                            && export.take().is_some()
                        {
                            cx.notify();
                        }
                    }));
                rows = rows.child(row);
            }
        }
        return Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .id("desktop.header.menu.dismiss")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.close_header_overlay(window, cx)
                        })),
                )
                .child(menu.child(scroll.viewport(rows, cx.entity_id())))
                .children(export.as_ref().map(|anchor| {
                    export_menu::submenu(
                        target,
                        (left, menu_width, anchor),
                        size,
                        is_page,
                        palette,
                        shell.state.theme,
                        cx,
                    )
                }))
                .into_any_element(),
        );
    }

    if let OverlayKind::Trash(ref prompt) = overlay.kind {
        let card = prompt.render(target, shell, size, palette, cx);
        return Some(center_dialog(card, palette, cx));
    }
    let (title, max_width) = match overlay.kind {
        OverlayKind::Info => ("Page information", 504.0),
        OverlayKind::Share { .. } | OverlayKind::ShareExport(_) => ("Share", 480.0),
        OverlayKind::Menu { .. } | OverlayKind::Trash(_) | OverlayKind::Import(_) => return None,
    };
    let heading = div()
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .justify_between()
        .text_size(px(18.0))
        .font_weight(ui::FontWeight::SEMIBOLD)
        .child(title)
        .child(icon_button(
            "desktop.header.dialog.close",
            icons::CLOSE.svg.as_bytes(),
            false,
            palette,
            cx.listener(|shell, _, window, cx| shell.close_header_overlay(window, cx)),
        ));
    let mut card = div()
        .id("desktop.header.dialog")
        .snapshot("desktop.header.dialog", Some("desktop.shell.root"))
        .track_focus(&shell.header_focus)
        .w(px((width - 32.0).clamp(0.0, max_width)))
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .p(px(20.0))
        .rounded(px(12.0))
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(
            shell.state.theme,
            "--affine-popover-shadow",
        ))
        .text_color(palette.text_primary)
        .occlude()
        .child(heading);
    card.style().max_size.height = Some(px((height - 32.0).max(0.0)).into());
    match overlay.kind {
        OverlayKind::Info => {
            card = card.child(render_doc_info_body(
                cx.entity(),
                target.doc.clone(),
                target.workspace.clone(),
                shell.header_focus.clone(),
                palette,
            ));
        }
        OverlayKind::ShareExport(ref scroll) => {
            let is_page = shell.state.split.panes[target.pane_index(shell)?].active_mode()
                == DocViewMode::Page;
            card = card
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(export_menu::share_tabs(true, palette, cx))
                .child(export_menu::share_panel(
                    target, scroll, is_page, palette, cx,
                ));
        }
        OverlayKind::Share { choices, copied } => {
            let mode = shell.state.split.panes[target.pane_index(shell)?].active_mode();
            let default = (mode == DocViewMode::Edgeless).then_some(mode);
            let origin = if shell.state.web_chrome {
                playground::default_block_link_origin()
            } else {
                shell
                    .editor_host
                    .workspace_origins
                    .get(&target.workspace)
                    .cloned()
                    .unwrap_or_else(playground::default_block_link_origin)
            };
            let base = if shell.state.web_chrome {
                ShareUrlBase::Web(&origin)
            } else {
                ShareUrlBase::Native(&origin)
            };
            let publish_section =
                share_publish::render_publish_to_web_section(shell, &target.doc, palette, cx);
            let copy = |id, label, mode| {
                let link = build_share_doc_url(base, target, mode);
                button(
                    id,
                    false,
                    palette,
                    cx.listener(move |shell, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                        if let Some(overlay) = &mut shell.header_overlay {
                            overlay.kind = OverlayKind::Share {
                                choices: false,
                                copied: true,
                            };
                        }
                        cx.notify();
                    }),
                )
                .px(px(12.0))
                .text_size(px(14.0))
                .child(label)
            };
            let name = shell
                .state
                .route_title(&crate::split_view::DesktopRoute::Doc(target.doc.clone()));
            card = card
                .child(export_menu::share_tabs(false, palette, cx))
                .child(div().truncate().child(name))
                .children(publish_section)
                .child(
                    div()
                        .flex()
                        .gap(px(4.0))
                        .child(
                            copy(
                                "desktop.header.share.copy",
                                if copied { "Link copied" } else { "Copy link" },
                                default,
                            )
                            .flex_1()
                            .text_color(palette.accent),
                        )
                        .child(icon_button(
                            "desktop.header.share.modes",
                            crate::CHEVRON_DOWN_SVG,
                            false,
                            palette,
                            cx.listener(move |shell, _, _, cx| {
                                if let Some(overlay) = &mut shell.header_overlay {
                                    overlay.kind = OverlayKind::Share {
                                        choices: !choices,
                                        copied: false,
                                    };
                                }
                                cx.notify();
                            }),
                        )),
                )
                .children(choices.then(|| {
                    div().flex().flex_col().gap(px(4.0)).children(
                        [
                            (
                                "desktop.header.share.page",
                                "Copy Page link",
                                DocViewMode::Page,
                            ),
                            (
                                "desktop.header.share.edgeless",
                                "Copy Edgeless link",
                                DocViewMode::Edgeless,
                            ),
                        ]
                        .map(|(id, label, mode)| copy(id, label, Some(mode))),
                    )
                }));
        }
        OverlayKind::Menu { .. } | OverlayKind::Trash(_) | OverlayKind::Import(_) => return None,
    }
    Some(center_dialog(card, palette, cx))
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, editor_host::tests::open_test_shell, palette_for};

    #[test]
    fn share_dialog_copies_default_and_explicit_modes_on_both_hosts() {
        for web in [false, true] {
            for current in [DocViewMode::Page, DocViewMode::Edgeless] {
                let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
                state.web_chrome = web;
                state.split.active_mut().set_mode(current);
                let (_, app, handle, window) = open_test_shell(state, 1280, 800);
                let base = app.update(|app| {
                    handle
                        .update(app, |shell, window, cx| {
                            let pane = shell.state.split.active();
                            let target = DocTarget {
                                doc: pane.active_route().doc_id().unwrap().to_owned(),
                                workspace: shell.state.store.active_workspace().id.clone(),
                                pane: pane.id,
                                tab: pane.active_tab().id,
                            };
                            let base = if web {
                                format!(
                                    "https://app.affine.pro/desktop/?workspace={}&doc={}",
                                    target.workspace, target.doc
                                )
                            } else {
                                format!(
                                    "https://app.affine.pro/workspace/{}/{}",
                                    target.workspace, target.doc
                                )
                            };
                            shell.show_header_overlay(HeaderOverlay::share(target), window, cx);
                            base
                        })
                        .unwrap()
                });
                window.request_frame();
                let click = |id: &str| {
                    let position = app.update(|app| {
                        handle
                            .update(app, |_, window, _| {
                                let bounds = window.frame_snapshot().elements[id].bounds;
                                ui::point(
                                    px(bounds.x + bounds.width / 2.0),
                                    px(bounds.y + bounds.height / 2.0),
                                )
                            })
                            .unwrap()
                    });
                    window.simulate_click(position);
                    window.request_frame();
                };
                let default = (current == DocViewMode::Edgeless).then_some("edgeless");
                for (action, mode) in [
                    ("copy", default),
                    ("page", Some("page")),
                    ("edgeless", Some("edgeless")),
                ] {
                    if action != "copy" {
                        click("desktop.header.share.modes");
                    }
                    click(&format!("desktop.header.share.{action}"));
                    let query = mode.map_or(String::new(), |mode| {
                        let separator = if web { '&' } else { '?' };
                        format!("{separator}mode={mode}")
                    });
                    app.update(|app| {
                        assert_eq!(
                            app.read_from_clipboard().and_then(|item| item.text()),
                            Some(format!("{base}{query}"))
                        );
                        handle
                            .update(app, |shell, _, _| {
                                assert!(matches!(
                                    shell.header_overlay.as_ref().unwrap().kind,
                                    OverlayKind::Share {
                                        choices: false,
                                        copied: true
                                    }
                                ));
                            })
                            .unwrap();
                    });
                }
            }
        }
    }

    #[test]
    fn share_export_scrolls_print_into_view_in_a_short_window() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.split.active_mut().set_mode(DocViewMode::Page);
        let (_, app, handle, window) = open_test_shell(state, 1280, 300);
        app.update(|app| {
            handle
                .update(app, |shell, window, cx| {
                    let pane = shell.state.split.active();
                    let target = DocTarget {
                        doc: pane.active_route().doc_id().unwrap().to_owned(),
                        workspace: shell.state.store.active_workspace().id.clone(),
                        pane: pane.id,
                        tab: pane.active_tab().id,
                    };
                    shell.show_header_overlay(HeaderOverlay::share(target), window, cx);
                })
                .unwrap();
        });
        window.request_frame();
        let bounds = |id: &str| {
            app.update(|app| {
                handle
                    .update(app, |_, window, _| {
                        window
                            .frame_snapshot()
                            .elements
                            .get(id)
                            .map(|element| element.bounds)
                    })
                    .unwrap()
            })
        };
        let center = |bounds: ui::SnapshotRect| {
            ui::point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.y + bounds.height / 2.0),
            )
        };
        window.simulate_click(center(bounds("desktop.header.share.tab_export").unwrap()));
        window.request_frame();

        let viewport = bounds("desktop.header.share.export_scroll").unwrap();
        let print_id = "desktop.header.export.print";
        let bottom = viewport.y + viewport.height;
        assert!(bounds(print_id).is_none_or(|row| row.y + row.height > bottom));
        let position = center(viewport);
        window.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: ui::Modifiers::default(),
        }));
        window.dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
            position,
            delta: ui::ScrollDelta::Pixels(ui::point(px(0.0), px(-240.0))),
            modifiers: ui::Modifiers::default(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
        window.request_frame();

        let print = bounds(print_id).expect("Print row after scrolling");
        assert!(
            print.y >= viewport.y && print.bottom() <= bottom + 1.0,
            "Print {print:?} must fit inside {viewport:?} after scrolling"
        );
        window.simulate_click(center(print));
        app.update(|app| {
            handle
                .update(app, |shell, _, _| {
                    assert!(shell.header_overlay.is_none());
                })
                .unwrap();
        });
    }

    #[test]
    fn trashed_documents_cannot_open_an_existing_header_menu() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        app.update(|app| {
            handle
                .update(app, |shell, window, cx| {
                    let pane = shell.state.split.active();
                    let doc = pane.active_route().doc_id().unwrap().to_owned();
                    let target = DocTarget {
                        doc: doc.clone(),
                        workspace: shell.state.store.active_workspace().id.clone(),
                        pane: pane.id,
                        tab: pane.active_tab().id,
                    };
                    shell.state.store.docs.get_mut(&doc).unwrap().meta.trashed = true;
                    shell.show_header_overlay(
                        HeaderOverlay::menu(target.clone(), 1200.0, 80.0, false),
                        window,
                        cx,
                    );
                    assert!(shell.header_overlay.is_none());
                    shell.header_overlay = Some(HeaderOverlay::menu(target, 1200.0, 80.0, false));
                    assert!(
                        render_header_overlay(
                            shell,
                            (1280.0, 800.0),
                            palette_for(ThemeMode::Light),
                            cx
                        )
                        .is_none()
                    );
                })
                .unwrap();
        });
    }
}
