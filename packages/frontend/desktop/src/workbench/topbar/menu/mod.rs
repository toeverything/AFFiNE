mod export_menu;
mod import_dialog;
mod share_copy_link;
mod share_menu;
mod share_publish;
mod trash_confirm;

use std::{cell::Cell, rc::Rc};

use affine_store::directory::DocMode;
use ui::{
    AnyElement, Bounds, Context, InteractiveElement, IntoElement, ParentElement, Pixels,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px, svg,
};

use crate::{
    WorkspaceKind, split_view::DocViewMode, state::DocInspectorTab,
    views_extra::render_doc_info_body,
};

use ui_tokens::icons;

use super::{
    APP_TABS_HEIGHT, ControlId, DesktopPalette, DesktopShellView, DocTarget, HEADER_HEIGHT,
    SPLIT_BREAKPOINT, backdrop, button, doc_link, glyph, icon_button,
};

use trash_confirm::{OverlayScroll, TrashConfirm, center_dialog};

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
        picking_server: bool,
        bounds: ShareOverlayBounds,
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
                picking_server: false,
                bounds: ShareOverlayBounds::default(),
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

#[derive(Clone, Copy)]
enum MenuAction {
    Rename,
    SwitchMode(DocMode, DocViewMode),
    NewTab,
    Outline,
    Frames,
    Favorite,
    ToggleLock,
    ToggleTemplate,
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
                | Self::ToggleTemplate
                | Self::Duplicate
                | Self::Import
                | Self::Trash
        )
    }

    fn edits_locked_pane(self) -> bool {
        matches!(
            self,
            Self::Rename | Self::SwitchMode(..) | Self::ToggleTemplate | Self::Trash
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
    if (!shell.can_edit_doc(&target.doc) && action.edits_doc())
        || (action.edits_locked_pane()
            && shell.is_pane_readonly(target.pane, target.tab, &target.doc))
    {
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
                    &doc_link::build_share_doc_url(
                        doc_link::ShareUrlBase::Web(""),
                        target,
                        None,
                        None,
                    ),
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
        MenuAction::ToggleLock => {
            shell.toggle_pane_lock(target.pane, target.tab, &target.doc);
        }
        MenuAction::ToggleTemplate => {
            if shell.can_edit_doc(&target.doc) {
                let next = !shell.state.store.doc_is_template(&target.doc);
                if shell.state.store.set_doc_is_template(&target.doc, next) {
                    shell.flush_persistence();
                }
            }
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
    let locked = !shell.can_edit_doc(&entry.meta.id);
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
        let t = crate::i18n::workbench(&shell.state.display_language);
        let hm = crate::i18n::header_menu(&shell.state.display_language);
        // The row sets the default mode of the document, so it reads the
        // stored default mode and not the mode that the pane shows.
        let (mode, view_mode, default_label, default_icon) = match entry.meta.default_mode {
            DocMode::Page => (
                DocMode::Edgeless,
                DocViewMode::Edgeless,
                hm.default_to_edgeless,
                icons::EDGELESS,
            ),
            DocMode::Edgeless => (
                DocMode::Page,
                DocViewMode::Page,
                hm.default_to_page,
                icons::PAGE,
            ),
        };
        let (favorite_label, favorite_icon) = if entry.meta.is_favorite {
            (t.remove_from_favorites, icons::FAVORITED)
        } else {
            (t.favorite_action, icons::FAVORITE)
        };
        let is_template = shell.state.store.doc_is_template(&entry.meta.id);
        let (template_label, template_icon) = if is_template {
            (hm.remove_from_templates, icons::TEMPLATE)
        } else {
            (hm.save_as_template, icons::TEMPLATE)
        };
        let can_toggle_lock = shell.can_edit_doc(&entry.meta.id);
        let pane_locked = shell.is_pane_locked(target.pane, target.tab, &entry.meta.id);
        let (lock_label, lock_icon) = if pane_locked {
            (hm.unlock_page, icons::UNLOCK)
        } else {
            (hm.lock_page, icons::LOCK)
        };
        use MenuAction::*;
        let row = |action, id, label, icon| Some((action, id, label, icon));
        let default_mode = SwitchMode(mode, view_mode);
        let groups: &[&[_]] = &[
            &[show_share.then_some((Share, "share", t.share, icons::SHARE))],
            &[
                (!is_journal).then_some((Rename, "rename", t.rename, icons::EDIT)),
                row(default_mode, "switch_mode", default_label, default_icon),
                row(Favorite, "favorite", favorite_label, favorite_icon),
                can_toggle_lock.then_some((ToggleLock, "lock_page", lock_label, lock_icon)),
                row(ToggleTemplate, "template", template_label, template_icon),
            ],
            &[
                row(NewTab, "new_tab", t.open_in_new_tab, icons::OPEN_IN_NEW),
                (width >= SPLIT_BREAKPOINT).then_some((
                    Split,
                    "split",
                    t.open_in_split_view,
                    icons::SPLIT_VIEW,
                )),
            ],
            &[
                row(Info, "doc_info", t.view_info, icons::INFORMATION),
                if is_page {
                    row(Outline, "toc", hm.view_toc, icons::TOC)
                } else {
                    row(Frames, "frames", hm.view_all_frames, icons::FRAME)
                },
                (shell.active_cloud_workspace().is_some() && shell.collab.has_history_port)
                    .then_some((History, "history", hm.history, icons::HISTORY)),
            ],
            &[
                (!is_journal).then_some((Duplicate, "duplicate", t.duplicate, icons::DUPLICATE)),
                row(Import, "import", t.import, icons::IMPORT),
                row(
                    Export,
                    "export",
                    crate::i18n::export_menu(&shell.state.display_language).export,
                    icons::ARROW_UP_BIG_TOP,
                ),
            ],
            &[row(Trash, "trash", t.move_to_trash, icons::DELETE)],
        ];
        let groups = groups
            .iter()
            .filter(|group| group.iter().any(Option::is_some));

        let menu_width = (width - 16.0).clamp(0.0, 228.0);
        let row_height = if height < 520.0 { 26.0 } else { 32.0 };
        let menu_height = 1.0
            + groups
                .clone()
                .map(|group| 9.0 + row_height * group.iter().flatten().count() as f32)
                .sum::<f32>();
        let top = top.min((height - menu_height - 8.0).max(8.0));
        let left = (right - menu_width).clamp(8.0, (width - menu_width - 8.0).max(8.0));
        let mut menu = div()
            .id("desktop.header.menu")
            .snapshot(
                ui::snap_id!("desktop.header.menu"),
                Some("desktop.shell.root"),
            )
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
                    || (pane_locked && action.edits_locked_pane())
                    || (matches!(action, Duplicate) && !entry.is_hydrated());
                let danger = matches!(action, Trash);
                let icon_color = if matches!(action, Favorite) && entry.meta.is_favorite {
                    palette.accent
                } else {
                    palette.text_primary
                };
                if matches!(action, Export) {
                    rows = rows.child(export_menu::trigger(palette, cx));
                    continue;
                }
                let target = target.clone();
                let on_click = cx.listener(move |shell, _, window, cx| {
                    run_menu_action(action, &target, shell, palette, window, cx);
                });
                let group = "header-menu-danger";
                let base = if danger {
                    let el = div()
                        .id(id)
                        .snapshot(
                            ui::snap_id!("desktop.header.menu.{id}"),
                            Some("desktop.workbench.topbar"),
                        )
                        .flex_shrink(0.0)
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center();
                    if disabled {
                        el.opacity(0.3).cursor(ui::CursorStyle::Arrow)
                    } else {
                        el.group(group)
                            .tab_index(0)
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.danger_soft).text_color(palette.danger))
                            .focus_visible(move |s| s.bg(palette.bg_active))
                            .on_click(on_click)
                    }
                } else {
                    button(
                        ControlId::new(id, ui::snap_id!("desktop.header.menu.{id}")),
                        disabled,
                        palette,
                        on_click,
                    )
                };
                let mut row = base
                    .h(px(row_height))
                    .snapshot_text(label)
                    .px(px(8.0))
                    .text_size(px(14.0))
                    .text_color(palette.text_primary)
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                svg()
                                    .data(icon.svg.as_bytes())
                                    .w(px(18.0))
                                    .h(px(18.0))
                                    .text_color(icon_color)
                                    .when(danger && !disabled, |icon| {
                                        icon.group_hover(group, move |s| {
                                            s.text_color(palette.danger)
                                        })
                                    }),
                            )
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
    if matches!(
        overlay.kind,
        OverlayKind::Share { .. } | OverlayKind::ShareExport(_)
    ) {
        return share_menu::render(shell, target, size, palette, cx);
    }
    if !matches!(overlay.kind, OverlayKind::Info) {
        return None;
    }
    let page_info_title = crate::i18n::header_menu(&shell.state.display_language).page_information;
    let copy = crate::i18n::page_header(&shell.state.display_language);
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
            ui::SharedString::new_static(copy.untitled)
        } else {
            raw_title.clone().into()
        };
        let mut el = div()
            .id("desktop.header.info.title")
            .snapshot(
                ui::snap_id!("desktop.header.info.title"),
                Some("desktop.header.dialog"),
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
            Some("desktop.shell.root"),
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
            palette,
        ));
    card.style().max_size.height = Some(px((height - 32.0).max(0.0)).into());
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
        let hm = crate::i18n::header_menu("en");
        for (stored, shown, label, next) in [
            (
                DocMode::Page,
                DocViewMode::Page,
                hm.default_to_edgeless,
                DocMode::Edgeless,
            ),
            (
                DocMode::Page,
                DocViewMode::Edgeless,
                hm.default_to_edgeless,
                DocMode::Edgeless,
            ),
            (
                DocMode::Edgeless,
                DocViewMode::Page,
                hm.default_to_page,
                DocMode::Page,
            ),
            (
                DocMode::Edgeless,
                DocViewMode::Edgeless,
                hm.default_to_page,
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
                            HeaderOverlay::menu(target, 1200.0, 80.0, false),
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
                                    (sprite.bounds.size.width.0 - 18.0).abs() <= 0.5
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
            assert_eq!(rest_icon, palette.text_primary, "{theme:?} rest icon");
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
}
