mod actions;
mod export_menu;
mod history_tips;
mod import_dialog;
mod share_copy_link;
mod share_menu;
mod share_publish;
mod trash_confirm;

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    AnyElement, Bounds, Context, InteractiveElement, IntoElement, ParentElement, Pixels, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    WorkspaceKind,
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement, TriggerBounds},
    split_view::DocViewMode,
    state::DocInspectorTab,
    views_extra::render_doc_info_body,
};

use ui_tokens::icons;

use super::{
    APP_TABS_HEIGHT, ControlId, DesktopPalette, DesktopShellView, DocTarget, HEADER_HEIGHT,
    SPLIT_BREAKPOINT, button, detail_header::shows_lock_button, doc_link, glyph, icon_button,
};
use crate::widgets::menu_item::{MENU_GAP, MenuRowKind, menu_divider, menu_row, menu_surface};

use actions::{MenuAction, run_menu_action};
use trash_confirm::{OverlayScroll, TrashConfirm, center_dialog};

/// The space that the `More` menu keeps from the edges of the window.
const MENU_MARGIN: f32 = 8.0;

pub(in crate::workbench) struct HeaderOverlay {
    target: DocTarget,
    kind: OverlayKind,
}

#[derive(Clone, Default)]
pub(super) struct ShareOverlayBounds {
    pub(super) card: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) access_trigger: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) access_panel: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) access_open: Rc<Cell<bool>>,
    pub(super) copy_group: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) modes: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) dropdown: Rc<Cell<Option<Bounds<Pixels>>>>,
}

enum OverlayKind {
    Menu {
        /// The `More` button of the header, with the height of the header row. The button
        /// writes it on each frame, so the menu follows the button when the window or the pane
        /// changes size.
        anchor: TriggerBounds,
        /// The `Export` row, which anchors the export submenu.
        export_row: TriggerBounds,
        show_share: bool,
        /// The anchor's header updates this before the menu renders on each frame.
        hide_doc_actions: Cell<bool>,
        scroll: OverlayScroll,
        export: Option<export_menu::ExportSubmenu>,
    },
    Trash(TrashConfirm),
    HistoryTips(history_tips::HistoryTips),
    Info,
    Import(import_dialog::ImportDialog),
    ShareExport(OverlayScroll),
    Share {
        choices: bool,
        copied: bool,
        picking_server: bool,
        bounds: ShareOverlayBounds,
    },
}

impl HeaderOverlay {
    pub(super) fn menu(target: DocTarget, anchor: TriggerBounds, show_share: bool) -> Self {
        Self {
            target,
            kind: OverlayKind::Menu {
                anchor,
                export_row: TriggerBounds::default(),
                show_share,
                hide_doc_actions: Cell::default(),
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
            OverlayKind::Import(_) | OverlayKind::HistoryTips(_) => {
                shell.state.store.active_workspace().id == self.target.workspace
            }
            OverlayKind::Menu { .. } | OverlayKind::ShareExport(_) => {
                self.target.pane_index(shell).is_some()
            }
            OverlayKind::Share { .. } => {
                self.target.pane_index(shell).is_some() && !shell.workspace_sharing_disabled()
            }
        }
    }

    pub(super) fn share(target: DocTarget) -> Self {
        Self {
            target,
            kind: OverlayKind::Share {
                choices: false,
                copied: false,
                picking_server: false,
                bounds: ShareOverlayBounds::default(),
            },
        }
    }
}

impl DesktopShellView {
    /// Update the open menu with the current header layout and return its button anchor.
    pub(super) fn refresh_header_menu_anchor(
        &self,
        target: &DocTarget,
        hides_actions: bool,
    ) -> Option<TriggerBounds> {
        let overlay = self.header_overlay.as_ref()?;
        match &overlay.kind {
            OverlayKind::Menu {
                anchor,
                hide_doc_actions,
                ..
            } if overlay.target == *target => {
                hide_doc_actions.set(hides_actions);
                Some(anchor.clone())
            }
            _ => None,
        }
    }

    pub(crate) fn show_sidebar_doc_dialog(
        &mut self,
        doc: &str,
        trash: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.state.is_openable_doc(doc) || (trash && self.is_workspace_readonly()) {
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
            HeaderOverlay::trash_with_copy(target, trash_confirm::TrashCopy::Sidebar, cx)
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
        if self.title_edit.as_ref().is_some_and(|edit| {
            if edit.is_dialog() {
                !matches!(
                    self.header_overlay.as_ref().map(|o| &o.kind),
                    Some(OverlayKind::Info)
                ) || self.state.store.active_workspace().id != edit.target.workspace
                    || !self.state.is_openable_doc(&edit.target.doc)
            } else {
                edit.target.pane_index(self).is_none()
            }
        }) {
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
        if matches!(
            overlay.kind,
            OverlayKind::Menu {
                show_share: true,
                ..
            }
        ) {
            self.ensure_workspace_sharing_loaded(true, cx);
        }
        if matches!(overlay.kind, OverlayKind::Share { .. }) {
            self.ensure_workspace_sharing_loaded(true, cx);
            if self.workspace_sharing_disabled() {
                return;
            }
        }
        self.finish_title_edit(true, cx);
        let is_cloud = self.state.store.active_workspace().kind == WorkspaceKind::Cloud;
        let share_doc = (is_cloud && matches!(overlay.kind, OverlayKind::Share { .. }))
            .then(|| overlay.target.doc.clone());
        self.header_overlay = Some(overlay);
        self.update_shell_focus(Some(self.header_focus.clone()), window, cx);
        if let Some(doc_id) = share_doc {
            self.load_doc_share_state(&doc_id, cx);
        }
        cx.notify();
    }

    pub(in crate::workbench) fn dismiss_header_overlay_sublayer(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.title_edit.as_ref().is_some_and(|e| e.is_dialog()) && !self.title_is_composing(cx) {
            self.finish_title_edit(false, cx);
            return true;
        }
        let Some(overlay) = &mut self.header_overlay else {
            return false;
        };
        let dismissed = match &mut overlay.kind {
            OverlayKind::Share {
                choices,
                picking_server,
                bounds,
                ..
            } => {
                if bounds.access_open.replace(false) {
                    bounds.access_panel.set(None);
                    true
                } else if *choices {
                    *choices = false;
                    bounds.dropdown.set(None);
                    true
                } else if *picking_server {
                    *picking_server = false;
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if dismissed {
            cx.notify();
        }
        dismissed
    }

    pub fn close_header_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.title_edit.as_ref().is_some_and(|e| e.is_dialog()) {
            self.finish_title_edit(true, cx);
        }
        if self.header_overlay.take().is_some() {
            self.update_shell_focus(None, window, cx);
            cx.notify();
        }
    }
}

/// A row of a header menu, with the focus of a header button.
fn menu_item(
    id: impl Into<ControlId>,
    label: &'static str,
    icon: icons::IconDef,
    kind: MenuRowKind,
    palette: DesktopPalette,
    on_click: impl Fn(&ui::ClickEvent, &mut Window, &mut ui::App) + 'static,
) -> Stateful<ui::Div> {
    let ControlId { element, snapshot } = id.into();
    menu_row(element, label, Some(icon.svg.as_bytes()), kind, palette)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench.topbar")))
        .snapshot_text(label)
        .when(kind != MenuRowKind::Disabled, |row| {
            row.tab_index(0)
                .focus_visible(move |style| style.bg(palette.bg_active))
                .on_click(on_click)
        })
}

pub(in crate::workbench) fn render_header_overlay(
    shell: &DesktopShellView,
    size: (f32, f32),
    direction: ui::Direction,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let overlay = shell.header_overlay.as_ref()?;
    if !overlay.is_current(shell) {
        return None;
    }
    match overlay.kind {
        OverlayKind::Import(ref state) => {
            return Some(import_dialog::render(state, shell, size, palette, cx));
        }
        OverlayKind::HistoryTips(ref tips) => return Some(tips.render(shell, size, palette, cx)),
        _ => {}
    }
    let target = &overlay.target;
    let entry = shell.state.store.get_doc(&target.doc)?;
    let (width, height) = size;
    if let OverlayKind::Menu {
        ref anchor,
        ref export_row,
        show_share,
        ref hide_doc_actions,
        ref scroll,
        ref export,
    } = overlay.kind
    {
        if entry.meta.trashed {
            return None;
        }
        // The button and the `Export` row write their bounds again while this frame paints. A
        // button that this frame does not show leaves no bounds, so the menu closes.
        anchor.set(None);
        export_row.set(None);
        let is_page =
            shell.state.split.panes[target.pane_index(shell)?].active_mode() == DocViewMode::Page;
        let is_journal = entry.meta.journal_date.is_some();
        let locale = shell.state.locale();
        use {Key::*, MenuAction::*};
        // The row sets the default mode of the document, so it reads the
        // stored default mode and not the mode that the pane shows.
        let (mode, view_mode, default_label, default_icon) = match entry.meta.default_mode {
            DocMode::Page => (
                DocMode::Edgeless,
                DocViewMode::Edgeless,
                DocHeaderMenuDefaultToEdgeless,
                icons::EDGELESS,
            ),
            DocMode::Edgeless => (
                DocMode::Page,
                DocViewMode::Page,
                DocHeaderMenuDefaultToPage,
                icons::PAGE,
            ),
        };
        let (favorite_label, favorite_icon) = if entry.meta.is_favorite {
            (ShellWorkbenchRemoveFromFavourites, icons::FAVORITED)
        } else {
            (ShellWorkbenchAddToFavourites, icons::FAVORITE)
        };
        let can_lock = shell.can_edit_doc(&entry.meta.id);
        let pane_locked = shell.is_pane_locked(target.pane, target.tab, &entry.meta.id);
        // The menu offers the lock only while the header hides its lock button.
        let lock_row =
            can_lock && !shows_lock_button(can_lock, pane_locked, hide_doc_actions.get());
        let store = &shell.state.store;
        let show_history =
            store.active_workspace().kind == WorkspaceKind::Cloud || store.can_enable_cloud();
        let row = |action, id, label, icon| Some((action, id, label, icon));
        let opt = |cond: bool, action, id, label, icon| cond.then_some((action, id, label, icon));
        let default_mode = SwitchMode(mode, view_mode);
        let groups: &[&[_]] = &[
            &[opt(
                show_share,
                Share,
                "share",
                ShellWorkbenchShare,
                icons::SHARE,
            )],
            &[
                opt(
                    !is_journal,
                    Rename,
                    "rename",
                    ShellWorkbenchRename,
                    icons::EDIT,
                ),
                row(default_mode, "switch_mode", default_label, default_icon),
                row(Favorite, "favorite", favorite_label, favorite_icon),
                opt(
                    lock_row,
                    ToggleLock,
                    "lock_page",
                    DocHeaderMenuLockPage,
                    icons::LOCK,
                ),
            ],
            &[
                row(
                    NewTab,
                    "new_tab",
                    ShellWorkbenchOpenInNewTab,
                    icons::OPEN_IN_NEW,
                ),
                opt(
                    width >= SPLIT_BREAKPOINT,
                    Split,
                    "split",
                    ShellWorkbenchOpenInSplitView,
                    icons::SPLIT_VIEW,
                ),
            ],
            &[
                row(Info, "doc_info", ShellWorkbenchViewInfo, icons::INFORMATION),
                if is_page {
                    row(Outline, "toc", DocHeaderMenuViewToc, icons::TOC)
                } else {
                    row(Frames, "frames", DocHeaderMenuViewAllFrames, icons::FRAME)
                },
                opt(
                    show_history,
                    History,
                    "history",
                    DocHeaderMenuHistory,
                    icons::HISTORY,
                ),
            ],
            &[
                opt(
                    !is_journal,
                    Duplicate,
                    "duplicate",
                    ShellWorkbenchDuplicate,
                    icons::DUPLICATE,
                ),
                row(Import, "import", ShellWorkbenchImport, icons::IMPORT),
                row(Export, "export", DocExportExport, icons::EXPORT),
            ],
            &[row(
                Trash,
                "trash",
                ShellWorkbenchMoveToTrash,
                icons::DELETE,
            )],
        ];
        let groups = groups
            .iter()
            .filter(|group| group.iter().any(Option::is_some));

        let mut menu = menu_surface("desktop.header.menu", shell.state.theme, palette)
            .snapshot(
                ui::snap_id!("desktop.header.menu"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .track_focus(&shell.header_focus);
        menu.style().max_size.height = Some(px((height - 2.0 * MENU_MARGIN).max(0.0)).into());
        let mut rows = div().flex().flex_col().gap(px(MENU_GAP));
        for (index, group) in groups.enumerate() {
            if index != 0 {
                rows = rows.child(menu_divider(palette));
            }
            for &(action, id, label, icon) in group.iter().flatten() {
                let label = label.t(locale);
                let disabled = !action.is_enabled(shell, target, entry.is_hydrated());
                let kind = match action {
                    Trash => MenuRowKind::Danger,
                    Favorite if entry.meta.is_favorite => MenuRowKind::Accent,
                    _ => MenuRowKind::Normal,
                };
                if matches!(action, Export) {
                    rows = rows.child(export_menu::trigger(export_row.clone(), palette, cx));
                    continue;
                }
                let target = target.clone();
                let on_click = cx.listener(move |shell, _, window, cx| {
                    run_menu_action(action, &target, shell, palette, window, cx);
                });
                let mut row = menu_item(
                    ControlId::new(id, ui::snap_id!("desktop.header.menu.{id}")),
                    label,
                    icon,
                    kind.enabled(!disabled),
                    palette,
                    on_click,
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
                .child(
                    AnchoredOverlay::for_trigger(
                        anchor.clone(),
                        OverlayPlacement::End,
                        menu.child(scroll.viewport(rows, cx.entity_id())),
                    )
                    .gap(px(0.0))
                    .margin(px(MENU_MARGIN))
                    .on_missing_trigger({
                        let shell = cx.entity();
                        move |window, app| {
                            let shell = shell.clone();
                            window.defer(app, move |window, app| {
                                shell.update(app, |shell, cx| {
                                    shell.close_header_overlay(window, cx)
                                });
                            });
                        }
                    }),
                )
                .children(export.as_ref().map(|submenu| {
                    export_menu::submenu(
                        target,
                        export_row.clone(),
                        submenu,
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
        return Some(center_dialog(card, palette, false, cx));
    }
    if matches!(
        overlay.kind,
        OverlayKind::Share { .. } | OverlayKind::ShareExport(_)
    ) {
        return share_menu::render(shell, target, size, direction, palette, cx);
    }
    if !matches!(overlay.kind, OverlayKind::Info) {
        return None;
    }
    let locale = shell.state.locale();
    let page_info_title = Key::DocHeaderMenuPageInformation.t(locale);
    let writable = shell.can_edit_doc(&target.doc);
    let raw_title = shell
        .state
        .store
        .get_doc(&target.doc)
        .map(|e| e.meta.title.clone())
        .unwrap_or_default();
    let heading = if let Some(edit) = &shell.title_edit
        && edit.is_dialog()
        && edit.target.doc == target.doc
        && edit.target.workspace == target.workspace
        && writable
    {
        div().w_full().child(edit.input.clone()).into_any_element()
    } else {
        let display_title: ui::SharedString = if raw_title.trim().is_empty() {
            ui::SharedString::new_static(Key::DocPageHeaderUntitled.t(locale))
        } else {
            raw_title.clone().into()
        };
        let mut el = div()
            .id("desktop.header.info.title")
            .snapshot(
                ui::snap_id!("desktop.header.info.title"),
                Some(ui::snap_id!("desktop.header.dialog")),
            )
            .snapshot_text(display_title.clone())
            .w_full()
            .min_h(px(32.0))
            .px(px(6.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .text_size(px(18.0))
            .font_weight(ui::FontWeight::SEMIBOLD)
            .text_color(if raw_title.trim().is_empty() {
                palette.text_muted
            } else {
                palette.text_primary
            })
            .truncate()
            .child(display_title);
        if writable {
            let target = target.clone();
            let original = raw_title;
            el = el
                .tab_stop(true)
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_overlay))
                .on_click(cx.listener(move |shell, _, window, cx| {
                    shell.begin_dialog_title_edit(
                        target.clone(),
                        original.clone(),
                        palette,
                        window,
                        cx,
                    );
                }));
        }
        el.into_any_element()
    };
    let mut card = div()
        .id("desktop.header.dialog")
        .snapshot(
            ui::snap_id!("desktop.header.dialog"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
        .snapshot_text(page_info_title)
        .track_focus(&shell.header_focus)
        .w(px((width - 32.0).clamp(0.0, 504.0)))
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
        .child(heading)
        .child(render_doc_info_body(
            cx.entity(),
            target.doc.clone(),
            target.workspace.clone(),
            shell.header_focus.clone(),
            true,
            palette,
        ));
    card.style().max_size.height = Some(px((height - 32.0).max(0.0)).into());
    Some(center_dialog(card, palette, false, cx))
}

#[cfg(test)]
mod tests {
    use ui_i18n::Locale;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DesktopAppState,
        editor_host::tests::open_test_shell,
        palette_for,
        widgets::menu_item::{MENU_MIN_WIDTH, MENU_PADDING},
    };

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
                                        copied: true,
                                        picking_server: false,
                                        ..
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
    fn default_mode_row_follows_the_stored_default_mode_in_both_view_modes() {
        const ROW: &str = "desktop.header.menu.switch_mode";
        let locale = Locale::En;
        for (stored, shown, label, next) in [
            (
                DocMode::Page,
                DocViewMode::Page,
                Key::DocHeaderMenuDefaultToEdgeless.t(locale),
                DocMode::Edgeless,
            ),
            (
                DocMode::Page,
                DocViewMode::Edgeless,
                Key::DocHeaderMenuDefaultToEdgeless.t(locale),
                DocMode::Edgeless,
            ),
            (
                DocMode::Edgeless,
                DocViewMode::Page,
                Key::DocHeaderMenuDefaultToPage.t(locale),
                DocMode::Page,
            ),
            (
                DocMode::Edgeless,
                DocViewMode::Edgeless,
                Key::DocHeaderMenuDefaultToPage.t(locale),
                DocMode::Page,
            ),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.display_language = "en".into();
            state.split.active_mut().set_mode(shown);
            let (_, app, handle, window) = open_test_shell(state, 1280, 800);
            let doc = app.update(|app| {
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
                        shell
                            .state
                            .store
                            .docs
                            .get_mut(&doc)
                            .unwrap()
                            .meta
                            .default_mode = stored;
                        shell.show_header_overlay(
                            HeaderOverlay::menu(target, TriggerBounds::default(), false),
                            window,
                            cx,
                        );
                        doc
                    })
                    .unwrap()
            });
            window.request_frame();
            let bounds = app.update(|app| {
                handle
                    .update(app, |_, window, _| {
                        let row = &window.frame_snapshot().elements[ROW];
                        assert_eq!(row.text.as_deref(), Some(label), "{stored:?} {shown:?}");
                        row.bounds
                    })
                    .unwrap()
            });
            window.simulate_click(ui::point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.y + bounds.height / 2.0),
            ));
            app.update(|app| {
                handle
                    .update(app, |shell, _, _| {
                        let meta = &shell.state.store.get_doc(&doc).unwrap().meta;
                        assert_eq!(meta.default_mode, next, "{stored:?} {shown:?}");
                        assert_eq!(
                            shell.state.split.active().active_mode(),
                            match next {
                                DocMode::Page => DocViewMode::Page,
                                DocMode::Edgeless => DocViewMode::Edgeless,
                            },
                        );
                    })
                    .unwrap();
            });
        }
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
                        HeaderOverlay::menu(target.clone(), TriggerBounds::default(), false),
                        window,
                        cx,
                    );
                    assert!(shell.header_overlay.is_none());
                    shell.header_overlay =
                        Some(HeaderOverlay::menu(target, TriggerBounds::default(), false));
                    assert!(
                        render_header_overlay(
                            shell,
                            (1280.0, 800.0),
                            ui::Direction::Ltr,
                            palette_for(ThemeMode::Light),
                            cx
                        )
                        .is_none()
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn header_menu_trash_row_colors_danger_only_on_hover() {
        const TRASH: &str = "desktop.header.menu.trash";
        let hsla_rgb = |color: ui::Hsla| {
            let rgba: ui::Rgba = color.into();
            [
                (rgba.r * 255.0).round() as u8,
                (rgba.g * 255.0).round() as u8,
                (rgba.b * 255.0).round() as u8,
            ]
        };
        let is_red_ink = |px: &image::Rgba<u8>| {
            px[0] > px[1].saturating_add(25) && px[0] > px[2].saturating_add(25)
        };
        let near_rgb = |px: &image::Rgba<u8>, target: [u8; 3]| {
            px[0].abs_diff(target[0]) <= 2
                && px[1].abs_diff(target[1]) <= 2
                && px[2].abs_diff(target[2]) <= 2
        };

        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            let palette = palette_for(theme);
            let danger_soft_rgb = hsla_rgb(palette.danger_soft);
            let (_, app, handle, window) = open_test_shell(state, 1280, 800);
            window.request_frame();
            let more = app.update(|app| {
                handle
                    .update(app, |_, window, _| {
                        window.frame_snapshot().elements["desktop.topbar.more"].bounds
                    })
                    .unwrap()
            });
            window.simulate_click(ui::point(
                px(more.x + more.width / 2.0),
                px(more.y + more.height / 2.0),
            ));
            window.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                position: ui::point(px(4.0), px(4.0)),
                pressed_button: None,
                modifiers: ui::Modifiers::default(),
            }));
            window.request_frame();

            let inspect = || {
                app.update(|app| {
                    handle
                        .update(app, |_, window, _| {
                            let bounds = window.frame_snapshot().elements[TRASH].bounds;
                            let scene = window.rendered_scene();
                            let inside = |x: f32, y: f32| {
                                x >= bounds.x
                                    && x <= bounds.right()
                                    && y >= bounds.y
                                    && y <= bounds.bottom()
                            };
                            let icon_color = scene
                                .monochrome_sprites
                                .iter()
                                .rev()
                                .find(|sprite| {
                                    let c = sprite.bounds.center();
                                    (sprite.bounds.size.width.0 - 20.0).abs() <= 0.5
                                        && inside(c.x.0, c.y.0)
                                })
                                .expect("trash icon")
                                .color;
                            let has_soft_quad = scene.quads.iter().any(|quad| {
                                let c = quad.bounds.center();
                                inside(c.x.0, c.y.0)
                                    && quad.background == palette.danger_soft.into()
                            });
                            let image = window.render_to_image().expect("header menu frame");
                            (bounds, icon_color, has_soft_quad, image)
                        })
                        .unwrap()
                })
            };

            let (bounds, rest_icon, rest_soft_quad, rest_img) = inspect();
            assert_eq!(rest_icon, palette.icon_primary, "{theme:?} rest icon");
            assert!(!rest_soft_quad, "{theme:?} rest soft quad");
            let (x0, y0, x1, y1) = (
                bounds.x.ceil() as u32 + 1,
                bounds.y.ceil() as u32 + 1,
                bounds.right().floor() as u32 - 1,
                bounds.bottom().floor() as u32 - 1,
            );
            let mut rest_red = 0usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    if is_red_ink(rest_img.get_pixel(x, y)) {
                        rest_red += 1;
                    }
                }
            }
            assert_eq!(rest_red, 0, "{theme:?} resting row must have 0 red pixels");

            window.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                position: ui::point(
                    px(bounds.x + bounds.width / 2.0),
                    px(bounds.y + bounds.height / 2.0),
                ),
                pressed_button: None,
                modifiers: ui::Modifiers::default(),
            }));
            window.request_frame();

            let (_, hover_icon, hover_soft_quad, hover_img) = inspect();
            assert_eq!(hover_icon, palette.danger, "{theme:?} hover icon");
            assert!(hover_soft_quad, "{theme:?} hover soft quad");
            let icon_split_x = (bounds.x + 28.0).round() as u32;
            let (mut icon_red, mut label_red, mut soft_bg) = (0usize, 0usize, 0usize);
            for y in y0..y1 {
                for x in x0..x1 {
                    let pixel = hover_img.get_pixel(x, y);
                    if near_rgb(pixel, danger_soft_rgb) {
                        soft_bg += 1;
                    }
                    if is_red_ink(pixel) {
                        if x < icon_split_x {
                            icon_red += 1;
                        } else {
                            label_red += 1;
                        }
                    }
                }
            }
            assert!(
                soft_bg > 50,
                "{theme:?} hover must paint danger_soft fill (got {soft_bg})"
            );
            assert!(
                icon_red > 5,
                "{theme:?} hover must paint red icon pixels (got {icon_red})"
            );
            assert!(
                label_red > 5,
                "{theme:?} hover must paint red label pixels (got {label_red})"
            );
        }
    }

    #[test]
    fn more_menu_and_export_submenu_follow_the_button_when_the_window_or_split_view_resizes() {
        use ui::PlatformWindow as _;

        for split in [false, true] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            if split {
                let doc = state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .unwrap()
                    .to_owned();
                state.open_doc_in_split_with_mode(doc, DocViewMode::Page);
                assert_eq!(state.split.panes.len(), 2);
            }
            let (_, app, handle, mut window) = open_test_shell(state, 1024, 768);
            window.request_frame();
            let (more, topbar) = if split {
                ("desktop.pane.1.topbar.more", "desktop.pane.1.topbar")
            } else {
                ("desktop.topbar.more", "desktop.workbench.topbar")
            };
            let rect = |id: &str| {
                app.update(|app| {
                    handle
                        .update(app, |_, window, _| {
                            window.frame_snapshot().elements.get(id).map(|e| e.bounds)
                        })
                        .unwrap()
                })
            };
            let click = |id: &str| {
                let b = rect(id).unwrap_or_else(|| panic!("{id}"));
                window.simulate_click(ui::point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
                window.request_frame();
            };
            click(more);
            click("desktop.header.menu.export");
            for (width, height) in [(1024.0, 768.0), (1600.0, 900.0), (1180.0, 700.0)] {
                window.resize(ui::size(px(width), px(height)));
                window.request_frame();
                let context = format!("split {split} at {width}x{height}");
                let button = rect(more).expect("more button");
                let header = rect(topbar).expect("topbar");
                let menu = rect("desktop.header.menu").expect(&context);
                let export = rect("desktop.header.export").expect(&context);
                assert!(
                    (menu.x + menu.width - (button.x + button.width)).abs() < 0.5,
                    "{context}: the menu ends at the button {menu:?} {button:?}"
                );
                assert!(
                    (menu.y - (header.y + header.height)).abs() < 1.0,
                    "{context}: the menu opens below the header {menu:?} {header:?}"
                );
                assert!(menu.width >= 180.0, "{context}: {menu:?}");
                // The submenu touches the row, which ends at the padding of the menu. It opens on
                // the right, or on the left when the window has no room on the right.
                let right_edge = menu.right() - MENU_PADDING;
                let right = export.x - right_edge;
                let left = menu.x + MENU_PADDING - export.right();
                assert!(
                    right.abs() < 0.5 && export.x + export.width <= width - 8.0
                        || left.abs() < 0.5 && right_edge + export.width > width - 8.0,
                    "{context}: the submenu opens beside the menu {export:?} {menu:?}"
                );
            }
        }
    }

    /// The shell of a showcase document at `width` x `height` with the texts of `language`, and
    /// helpers that read element bounds, click, and scroll.
    struct MenuShell {
        app: ui::ApplicationHandle,
        handle: ui::WindowHandle<DesktopShellView>,
        window: ui::HeadlessWindow,
    }

    impl MenuShell {
        fn open(language: &str, width: u32, height: u32) -> Self {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.display_language = language.to_owned();
            let (_, app, handle, window) = open_test_shell(state, width, height);
            window.request_frame();
            Self {
                app,
                handle,
                window,
            }
        }

        fn rect(&self, id: &str) -> Option<ui::SnapshotRect> {
            self.app.update(|app| {
                self.handle
                    .update(app, |_, window, _| {
                        window.frame_snapshot().elements.get(id).map(|e| e.bounds)
                    })
                    .unwrap()
            })
        }

        fn text(&self, id: &str) -> Option<String> {
            self.app.update(|app| {
                self.handle
                    .update(app, |_, window, _| {
                        window
                            .frame_snapshot()
                            .elements
                            .get(id)
                            .and_then(|e| e.text.clone())
                    })
                    .unwrap()
            })
        }

        fn click_at(&self, x: f32, y: f32) {
            self.window.simulate_click(ui::point(px(x), px(y)));
            self.window.request_frame();
        }

        fn read(&self, f: impl FnOnce(&DesktopShellView)) {
            self.app
                .update(|app| self.handle.update(app, |view, _, _| f(view)).unwrap());
        }

        fn update(&self, f: impl FnOnce(&mut DesktopShellView, &mut Context<DesktopShellView>)) {
            self.app
                .update(|app| self.handle.update(app, |view, _, cx| f(view, cx)).unwrap());
            self.window.request_frame();
        }

        fn click(&self, id: &str) {
            let b = self.rect(id).unwrap_or_else(|| panic!("{id}"));
            self.window
                .simulate_click(ui::point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
            self.window.request_frame();
        }

        fn pointer(&self, x: f32, y: f32) {
            self.window
                .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position: ui::point(px(x), px(y)),
                    pressed_button: None,
                    modifiers: ui::Modifiers::default(),
                }));
            self.window.request_frame();
        }

        fn scroll(&self, x: f32, y: f32, dy: f32) {
            self.window
                .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position: ui::point(px(x), px(y)),
                    delta: ui::ScrollDelta::Pixels(ui::point(px(0.0), px(dy))),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Pointer,
                }));
            // The first frame finds the trigger gone and defers the close; the second frame
            // shows the result.
            self.window.request_frame();
            self.window.request_frame();
        }
    }

    #[test]
    fn more_menu_and_export_submenu_widen_for_long_labels_and_keep_rows_on_one_line() {
        // A Turkish row of the menu and a Kazakh row of the submenu are wider than the minimum
        // width.
        for (language, panel, rows) in [
            (
                "tr",
                "desktop.header.menu",
                &["switch_mode", "favorite", "export", "trash"][..],
            ),
            (
                "kk",
                "desktop.header.export",
                &["markdown", "copy_markdown", "html"][..],
            ),
        ] {
            let shell = MenuShell::open(language, 1280, 800);
            shell.click("desktop.topbar.more");
            if panel == "desktop.header.export" {
                shell.click("desktop.header.menu.export");
            }
            let bounds = shell.rect(panel).unwrap_or_else(|| panic!("{panel}"));
            assert!(bounds.width > MENU_MIN_WIDTH, "{language}: {bounds:?}");
            assert!(bounds.x + bounds.width <= 1272.0, "{language}: {bounds:?}");
            let mut heights = Vec::new();
            for row in rows {
                let id = format!("{panel}.{row}");
                let row = shell.rect(&id).unwrap_or_else(|| panic!("{id}"));
                assert!(
                    row.x + row.width <= bounds.x + bounds.width,
                    "{id}: {row:?}"
                );
                heights.push(row.height);
            }
            // Rows of one menu have one height: a label that wraps would make its row taller.
            assert!(
                heights.windows(2).all(|pair| pair[0] == pair[1]),
                "{heights:?}"
            );
        }
    }

    #[test]
    fn export_submenu_closes_when_the_menu_scrolls_its_row_away_and_stays_closed() {
        // In a short window the menu scrolls, and the `Export` row starts below its fold.
        let shell = MenuShell::open("en", 1024, 360);
        shell.click("desktop.topbar.more");
        let menu = shell.rect("desktop.header.menu").expect("menu");
        let (x, top) = (menu.x + menu.width / 2.0, menu.y + 12.0);
        shell.scroll(x, top, -10_000.0);
        shell.click("desktop.header.menu.export");
        assert!(shell.rect("desktop.header.export").is_some());
        // The pointer leaves the menu, so no hover opens or closes the submenu.
        shell.pointer(2.0, 340.0);

        shell.scroll(x, top, 10_000.0);
        assert!(shell.rect("desktop.header.menu").is_some());
        assert!(shell.rect("desktop.header.export").is_none());

        // The row shows again, and the submenu waits for a new hover or click.
        shell.scroll(x, top, -10_000.0);
        assert!(shell.rect("desktop.header.export").is_none());
        shell.click("desktop.header.menu.export");
        assert!(shell.rect("desktop.header.export").is_some());
    }

    #[test]
    fn more_menu_and_export_submenu_scroll_to_their_last_row_in_a_short_window_and_run_it() {
        for (height, panel, last) in [
            (360, "desktop.header.menu", "desktop.header.menu.trash"),
            (240, "desktop.header.export", "desktop.header.export.print"),
        ] {
            let shell = MenuShell::open("en", 1024, height);
            shell.click("desktop.topbar.more");
            let scroll_to_end = |panel: &str| {
                let menu = shell.rect(panel).expect("menu");
                assert!(menu.y >= 0.0 && menu.bottom() <= height as f32, "{menu:?}");
                shell.scroll(menu.x + menu.width / 2.0, menu.center_y(), -10_000.0);
                menu
            };
            let mut menu = scroll_to_end("desktop.header.menu");
            if panel == "desktop.header.export" {
                shell.click("desktop.header.menu.export");
                menu = scroll_to_end(panel);
            }
            let row = shell.rect(last).expect("last row");
            assert!(
                row.y >= menu.y && (menu.bottom() - row.bottom() - MENU_PADDING).abs() < 0.5,
                "{last}: {row:?} must end at the padding of {menu:?}"
            );
            shell.click(last);
            assert!(shell.rect(panel).is_none(), "{last} closes its menu");
        }
    }

    #[test]
    fn more_menu_lists_the_rows_of_the_js_menu_in_a_local_workspace() {
        // `menu/index.tsx` of `0.27.5`: no `Save as template` row (the properties table has
        // the `Template` switch), no `Lock page` row beside the header lock button, and
        // `View history version` in every workspace.
        let shell = MenuShell::open("en", 1280, 800);
        shell.click("desktop.topbar.more");
        let rows = shell.app.update(|app| {
            shell
                .handle
                .update(app, |_, window, _| {
                    let mut rows: Vec<_> = window
                        .frame_snapshot()
                        .elements
                        .iter()
                        .filter_map(|(id, element)| {
                            let row = id.strip_prefix("desktop.header.menu.")?;
                            (!row.contains('.')).then(|| (element.bounds.y, row.to_owned()))
                        })
                        .collect();
                    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
                    rows.into_iter().map(|(_, row)| row).collect::<Vec<_>>()
                })
                .unwrap()
        });
        assert_eq!(
            rows,
            [
                "rename",
                "switch_mode",
                "favorite",
                "new_tab",
                "split",
                "doc_info",
                "toc",
                "history",
                "duplicate",
                "import",
                "export",
                "trash",
            ]
        );
        assert_eq!(
            shell.text("desktop.header.menu.history").as_deref(),
            Some(Key::DocHeaderMenuHistory.t(Locale::En))
        );
    }

    #[test]
    fn history_row_opens_the_sync_tips_dialog_in_a_local_workspace() {
        let locale = Locale::En;
        for (button, cloud_flow) in [
            ("desktop.header.history_tips.cancel", false),
            ("desktop.header.history_tips.backdrop", false),
            ("desktop.header.history_tips.confirm", true),
        ] {
            let shell = MenuShell::open("en", 1280, 800);
            shell.click("desktop.topbar.more");
            shell.click("desktop.header.menu.history");
            assert!(shell.rect("desktop.header.menu").is_none());
            for (id, text) in [
                ("title", Key::DocHistoryTipsTitle),
                ("description", Key::DocHistoryTipsDescription),
                ("cancel", Key::ShellWorkbenchCancel),
                ("confirm", Key::DocHistoryTipsConfirm),
            ] {
                assert_eq!(
                    shell
                        .text(&format!("desktop.header.history_tips.{id}"))
                        .as_deref(),
                    Some(text.t(locale)),
                    "{id}"
                );
            }
            let (card, art) = (
                shell.rect("desktop.header.history_tips").expect("card"),
                shell.rect("desktop.header.history_tips.art").expect("art"),
            );
            assert_eq!((card.width, art.width, art.height), (400.0, 400.0, 220.0));
            assert_eq!((art.x, art.y), (card.x, card.y));
            if button.ends_with("backdrop") {
                shell.click_at(4.0, 4.0);
            } else {
                shell.click(button);
            }
            assert!(
                shell.rect("desktop.header.history_tips").is_none(),
                "{button}"
            );
            shell.read(|view| {
                assert!(view.header_overlay.is_none(), "{button}");
                assert_eq!(
                    matches!(
                        view.cloud.dialog,
                        Some(crate::cloud::CloudDialog::SignIn { .. })
                    ),
                    cloud_flow,
                    "{button}"
                );
            });
        }
    }

    #[test]
    fn history_row_is_hidden_in_a_readonly_sqlite_preview() {
        let shell = MenuShell::open("en", 1280, 800);
        shell.update(|view, cx| {
            let store = &mut view.state.store;
            assert_eq!(store.active_workspace().kind, WorkspaceKind::Local);
            store.sqlite_backing = Some(crate::sqlite_loader::SqliteLazyBacking::new(
                "readonly-preview.affine",
                "preview",
                0,
            ));
            cx.notify();
        });
        shell.click("desktop.topbar.more");
        assert!(shell.rect("desktop.header.menu").is_some());
        assert!(shell.rect("desktop.header.menu.history").is_none());
    }

    #[test]
    fn lock_row_shows_only_while_the_header_hides_its_lock_button() {
        // A header under 300 px hides the button of an unlocked page.
        for (width, locked, label) in [
            (1280, false, None),
            (290, false, Some("Seite sperren")),
            (290, true, None),
        ] {
            let shell = MenuShell::open("de", width, 800);
            if locked {
                shell.update(|view, cx| {
                    let pane = view.state.split.active();
                    let (pane, tab) = (pane.id, pane.active_tab().id);
                    let doc = view.state.split.active().active_route().doc_id().unwrap();
                    let doc = doc.to_owned();
                    view.toggle_pane_lock(pane, tab, &doc);
                    cx.notify();
                });
            }
            let context = format!("{width} px, locked {locked}");
            assert_eq!(
                shell.rect("desktop.topbar.lock_toggle").is_some(),
                label.is_none(),
                "{context}"
            );
            shell.click("desktop.topbar.more");
            assert_eq!(
                shell.text("desktop.header.menu.lock_page").as_deref(),
                label,
                "{context}"
            );
            if label.is_some() {
                // The row locks the page, and the header then shows the button of the locked page.
                shell.click("desktop.header.menu.lock_page");
                assert!(shell.rect("desktop.topbar.lock_toggle").is_some());
                shell.click("desktop.topbar.more");
                assert!(shell.rect("desktop.header.menu.lock_page").is_none());
            }
        }
    }

    #[test]
    fn lock_row_follows_the_header_width_while_the_menu_is_open() {
        use ui::PlatformWindow as _;

        let mut shell = MenuShell::open("en", 300, 800);
        shell.click("desktop.topbar.more");
        for (width, narrow) in [(300.0, false), (299.0, true), (300.0, false)] {
            shell.window.resize(ui::size(px(width), px(800.0)));
            shell.window.request_frame();
            assert!(shell.rect("desktop.header.menu").is_some());
            assert_eq!(shell.rect("desktop.topbar.lock_toggle").is_none(), narrow);
            assert_eq!(
                shell.rect("desktop.header.menu.lock_page").is_some(),
                narrow
            );
        }
    }

    #[test]
    fn favorite_row_uses_add_and_remove_from_favourites_labels() {
        let shell = MenuShell::open("en", 1280, 800);
        shell.update(|view, cx| {
            let doc = view.state.split.active().active_route().doc_id().unwrap();
            let doc = doc.to_owned();
            if view.state.store.get_doc(&doc).unwrap().meta.is_favorite {
                view.state.store.toggle_favorite(&doc);
            }
            cx.notify();
        });
        shell.click("desktop.topbar.more");
        assert_eq!(
            shell.text("desktop.header.menu.favorite").as_deref(),
            Some("Add to favourites")
        );
        shell.click("desktop.header.menu.favorite");
        shell.click("desktop.topbar.more");
        assert_eq!(
            shell.text("desktop.header.menu.favorite").as_deref(),
            Some("Remove from favourites")
        );
    }
}
