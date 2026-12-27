//! Document trash confirmations opened from the header and the sidebar.

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use ui::{
    AnyElement, Context, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Stateful,
    Styled, Window, div,
};
use ui_i18n::Locale;

use super::{DesktopPalette, DesktopShellView, DocTarget, HeaderOverlay, OverlayKind};
pub(super) use crate::confirm_modal::OverlayScroll;
use crate::{
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, confirm_key,
    },
    split_view::DesktopRoute,
};

pub(super) struct TrashConfirm {
    copy: TrashCopy,
    focus: ConfirmFocus,
    focus_on_open: Cell<bool>,
    scroll: OverlayScroll,
}

#[derive(Clone, Copy)]
pub(super) enum TrashCopy {
    Header,
    Sidebar,
}

impl HeaderOverlay {
    pub(super) fn trash(target: DocTarget, cx: &Context<DesktopShellView>) -> Self {
        Self::trash_with_copy(target, TrashCopy::Header, cx)
    }

    pub(super) fn trash_with_copy(
        target: DocTarget,
        copy: TrashCopy,
        cx: &Context<DesktopShellView>,
    ) -> Self {
        Self {
            target,
            kind: OverlayKind::Trash(TrashConfirm {
                copy,
                focus: ConfirmFocus::new(cx),
                focus_on_open: Cell::new(true),
                scroll: OverlayScroll::default(),
            }),
        }
    }
}

fn can_trash_target(shell: &DesktopShellView, target: &DocTarget) -> bool {
    shell.state.store.active_workspace().id == target.workspace
        && !shell.is_pane_readonly(target.pane, target.tab, &target.doc)
}

impl DesktopShellView {
    /// Ask to move `doc` to the trash after a drop on the Trash row or the Quick Search
    /// command. Confirm checks the document and the write access again before it writes.
    pub(crate) fn confirm_move_to_trash(
        &mut self,
        doc: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let pane = self.state.split.active();
        let target = DocTarget {
            workspace: self.state.store.active_workspace().id.clone(),
            pane: pane.id,
            tab: pane.active_tab().id,
            doc: doc.to_owned(),
        };
        self.show_header_overlay(HeaderOverlay::trash(target, cx), window, cx);
        self.header_overlay.is_some()
    }

    fn confirm_header_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(overlay) = self.header_overlay.as_ref().filter(|overlay| {
            matches!(overlay.kind, OverlayKind::Trash(_)) && overlay.is_current(self)
        }) else {
            return;
        };
        if !can_trash_target(self, &overlay.target) {
            return;
        }
        let doc = overlay.target.doc.clone();
        let toast = matches!(
            overlay.kind,
            OverlayKind::Trash(TrashConfirm {
                copy: TrashCopy::Sidebar,
                ..
            })
        );
        self.sync_editors(cx);
        // `0.27.5` shows the toast only for a move from the document row of the sidebar.
        if self.state.trash_doc(&doc) && toast {
            self.show_line_toast(Key::ShellToastMovedToTrash.t(self.state.locale()), cx);
        }
        self.close_header_overlay(window, cx);
    }

    fn capture_header_trash_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(overlay) = &self.header_overlay else {
            return;
        };
        let OverlayKind::Trash(prompt) = &overlay.kind else {
            return;
        };
        let writable = can_trash_target(self, &overlay.target);
        match confirm_key(&prompt.focus, writable, event, window, cx) {
            Some(ConfirmKey::Dismiss) => self.close_header_overlay(window, cx),
            Some(ConfirmKey::Confirm) => self.confirm_header_trash(window, cx),
            None => {}
        }
    }
}

fn action(listener: impl Fn(&(), &mut Window, &mut ui::App) + 'static) -> ConfirmAction {
    Rc::new(move |window, app| listener(&(), window, app))
}

impl TrashConfirm {
    pub(super) fn render(
        &self,
        target: &DocTarget,
        shell: &DesktopShellView,
        viewport: (f32, f32),
        palette: DesktopPalette,
        cx: &mut Context<DesktopShellView>,
    ) -> Stateful<ui::Div> {
        let writable = can_trash_target(shell, target);
        let entity = cx.entity_id();
        let opening = self.focus_on_open.replace(false);
        if opening || !writable {
            let focus = self.focus.initial(writable).clone();
            let confirm = self.focus.confirm.clone();
            let scope = shell.header_focus.clone();
            // Focus the button after it mounts under the header focus scope.
            cx.defer(move |app| {
                let _ = app.with_window(entity, |window, app| {
                    if (opening || confirm.is_focused(window)) && scope.contains(&focus, window) {
                        window.focus(&focus, app);
                    }
                });
            });
        }
        let name = shell
            .state
            .route_title(&DesktopRoute::Doc(target.doc.clone()));
        let language = &shell.state.display_language;
        let locale = Locale::parse(language);
        let title = if name.trim().is_empty() {
            Key::ShellWorkbenchUntitled.t(locale)
        } else {
            &name
        };
        let heading = match self.copy {
            TrashCopy::Header => Key::ShellWorkbenchDeleteDocTitle,
            TrashCopy::Sidebar => Key::ShellWorkbenchMoveToTrash,
        };
        let description = affine_i18n::shell_delete_doc_description(locale, &title);
        ConfirmModal {
            ids: ConfirmIds {
                dialog: "desktop.header.dialog",
                close: "desktop.header.dialog.close",
                cancel: "desktop.header.trash.cancel",
                confirm: "desktop.header.trash.confirm",
                close_icon: ui::snap_id!("desktop.header.dialog.close.icon"),
                title: ui::snap_id!("desktop.header.trash.title"),
                body: ui::snap_id!("desktop.header.trash.body"),
                description: ui::snap_id!("desktop.header.trash.description"),
            },
            title: heading.t(locale).into(),
            description: description.into(),
            confirm_label: Key::ShellWorkbenchDelete.t(locale).into(),
            language,
            writable,
            focus: &self.focus,
            scroll: &self.scroll,
            entity,
            viewport,
            theme: shell.state.theme,
            palette,
            dismiss: action(
                cx.listener(|shell, _: &(), window, cx| shell.close_header_overlay(window, cx)),
            ),
            confirm: action(
                cx.listener(|shell, _: &(), window, cx| shell.confirm_header_trash(window, cx)),
            ),
        }
        .render(None)
        .track_focus(&shell.header_focus)
        .capture_key_down(cx.listener(DesktopShellView::capture_header_trash_key))
    }
}

/// Centers a dialog of the document header over a backdrop, as one layer of the dismiss stack.
/// `Escape` and a press on the backdrop close the overlay, unless the dialog is `persistent`.
pub(super) fn center_dialog(
    card: impl IntoElement + 'static,
    palette: DesktopPalette,
    persistent: bool,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let mut mask = div()
        .id("desktop.header.dialog.backdrop")
        .absolute()
        .inset_0()
        .snapshot(
            ui::snap_id!("desktop.header.dialog.backdrop"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
        .occlude()
        .bg(palette.scrim);
    if !persistent {
        mask = crate::confirm_modal::backdrop_press(mask);
    }
    let mask = mask.into_any_element();
    let card = card.into_any_element();
    let modal = crate::motion::modal_enter_layer(
        "header-center-dialog",
        ui_kit::motion::MODAL_FADE_SCALE,
        move |mask_style, card_style, _, _| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(mask_style.wrap(mask, crate::motion::OverlayTransform::MASK_FADE))
                .child(card_style.wrap(card, crate::motion::OverlayTransform::MODAL_FADE_SCALE))
                .into_any_element()
        },
    );
    let shell = cx.entity();
    ui_kit::dismiss_layer("desktop.header.dialog.layer", modal, move |window, app| {
        shell.update(app, |shell, cx| shell.close_header_overlay(window, cx));
    })
    .blocking(true)
    .persistent(persistent)
    .restore_focus(false)
    .into_any_element()
}
