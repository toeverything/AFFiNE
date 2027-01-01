//! Neutral confirmation modal handle for desktop shell contributions.

use std::{cell::RefCell, rc::Rc};

use affine_store::AccountScope;
use ui::{
    AnyElement, App, Context, FocusHandle, InteractiveElement as _, KeyDownEvent, SharedString,
    WeakEntity, Window, div,
};

use super::{CONTRIBUTED_ID_PREFIX, LivePanes};
use crate::{
    DesktopPalette,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, ConfirmSnapshots,
        OverlayScroll, confirm_key, float_confirm,
    },
    workbench::DesktopShellView,
};

type ConfirmScopeKey = (Option<AccountScope>, String, Option<u64>);

/// Configuration for opening a shell-hosted confirmation modal from a contribution.
pub struct ConfirmDialogSpec {
    /// Contribution identifier. It must start with [`CONTRIBUTED_ID_PREFIX`].
    pub id: &'static str,
    pub title: SharedString,
    pub body: SharedString,
    pub confirm_label: SharedString,
    /// Optional custom cancel button label. `None` uses the localized cancel label of the shell.
    pub cancel_label: Option<SharedString>,
    /// `true` styles the confirm button with the error fill. `false` uses the primary fill.
    pub destructive: bool,
    /// Runs once on settlement with `true` if confirmed or `false` if cancelled or preempted.
    pub on_result: Box<dyn FnOnce(bool, &mut App)>,
}

/// Handle for opening a neutral shell-hosted confirmation modal from contributions.
#[derive(Clone)]
pub struct ShellConfirmModal {
    shell: WeakEntity<DesktopShellView>,
    live: Rc<RefCell<LivePanes>>,
}

impl super::WindowContributions<'_> {
    /// Handle for opening a neutral shell-hosted confirmation modal.
    pub fn confirm_modal(&self) -> ShellConfirmModal {
        let contributions = &self.shell.contributions;
        ShellConfirmModal::new(contributions.shell.clone(), contributions.live.clone())
    }
}

impl ShellConfirmModal {
    pub(super) fn new(shell: WeakEntity<DesktopShellView>, live: Rc<RefCell<LivePanes>>) -> Self {
        Self { shell, live }
    }

    /// Open a confirmation modal. Returns `false` without invoking `spec.on_result` if called
    /// during render, if `spec.id` does not start with [`CONTRIBUTED_ID_PREFIX`], if the shell
    /// is gone, or if another confirmation or built-in shell modal is already open.
    pub fn open(&self, spec: ConfirmDialogSpec, cx: &mut App) -> bool {
        if self.live.borrow().rendering.get()
            || ui::draw_in_progress()
            || !spec.id.starts_with(CONTRIBUTED_ID_PREFIX)
        {
            return false;
        }
        let Some(entity) = self.shell.upgrade() else {
            return false;
        };
        entity.update(cx, |shell, cx| {
            shell.reconcile_contributed_confirm(cx);
            if shell.contributions.confirm.window_closed
                || shell.contributions.confirm.active.is_some()
                || shell.has_builtin_modal_excluding_confirm(cx)
                || !shell.active_confirm_workspace_accessible()
            {
                return false;
            }
            shell.contributions.confirm.seq = shell.contributions.confirm.seq.wrapping_add(1);
            let seq = shell.contributions.confirm.seq;
            let scope_key = shell.current_confirm_scope_key();
            shell.contributions.confirm.active = Some(ContributedConfirm {
                seq,
                spec,
                scope_key,
                focus: ConfirmFocus::new(cx),
                scroll: OverlayScroll::default(),
                needs_focus: true,
                restore_focus: None,
            });
            cx.notify();
            true
        })
    }
}

#[derive(Default)]
pub(crate) struct ConfirmModalState {
    pub(crate) active: Option<ContributedConfirm>,
    pub(crate) seq: u64,
    pub(crate) owner_window: Option<ui::WindowId>,
    pub(crate) window_closed: bool,
}

pub(crate) struct ContributedConfirm {
    pub(crate) seq: u64,
    pub(crate) spec: ConfirmDialogSpec,
    pub(crate) scope_key: ConfirmScopeKey,
    pub(crate) focus: ConfirmFocus,
    pub(crate) scroll: OverlayScroll,
    pub(crate) needs_focus: bool,
    pub(crate) restore_focus: Option<FocusHandle>,
}

fn defer_confirm_result(confirm: ContributedConfirm, outcome: bool, cx: &mut App) {
    let on_result = confirm.spec.on_result;
    cx.defer(move |cx| on_result(outcome, cx));
}

impl DesktopShellView {
    pub(crate) fn owns_window(&self, window: &ui::Window) -> bool {
        !self.contributions.confirm.window_closed
            && self.contributions.confirm.owner_window == Some(window.window_handle().window_id())
    }

    pub(crate) fn observe_contributed_confirm_lifecycle(cx: &mut Context<Self>) {
        let owner_window = cx.current_window_id();
        let weak_shell = cx.weak_entity();
        let window_closed_sub = owner_window.map(|owner_window_id| {
            cx.on_window_closed(move |app, closed_id| {
                if closed_id == owner_window_id
                    && let Some(entity) = weak_shell.upgrade()
                {
                    entity.update(app, |shell, cx| {
                        shell.contributions.confirm.window_closed = true;
                        shell.release_contributed_confirm(cx);
                    });
                }
            })
        });
        cx.on_release(move |shell, cx| {
            drop(window_closed_sub);
            shell.contributions.confirm.window_closed = true;
            shell.release_contributed_confirm(cx);
        })
        .detach();
    }

    pub(crate) fn current_confirm_scope_key(&self) -> ConfirmScopeKey {
        let (account, workspace_id) = self.active_workspace_scope_parts();
        let epoch = account.and_then(|a| self.cloud.session_epochs.get(a).copied());
        (account.cloned(), workspace_id.to_owned(), epoch)
    }

    fn active_confirm_workspace_accessible(&self) -> bool {
        let (account, workspace_id) = self.active_workspace_scope_parts();
        self.workspace_is_accessible_parts(account, workspace_id)
    }

    pub(crate) fn has_contributed_confirm(&self) -> bool {
        self.contributions.confirm.active.is_some()
    }

    pub(crate) fn has_builtin_modal_excluding_confirm(&self, cx: &mut Context<Self>) -> bool {
        self.has_panel_blocking_overlay()
            || crate::views_extra::has_active_trash_confirm(self, cx)
            || crate::views_extra::has_active_explorer_modal(self, cx)
            || self.page_header_overlay.is_some()
            || self.editor_host.edgeless_capture_stage().is_some()
            || self
                .editor_host
                .pane_entity(self.state.split.active().id)
                .is_some_and(|editor| editor.read(cx).is_presentation_fullscreen())
    }

    pub(crate) fn reconcile_contributed_confirm(&mut self, cx: &mut Context<Self>) {
        let should_cancel = self.contributions.confirm.active.as_ref().is_some_and(|c| {
            c.scope_key != self.current_confirm_scope_key()
                || self.has_builtin_modal_excluding_confirm(cx)
                || !self.active_confirm_workspace_accessible()
        });
        if should_cancel {
            self.settle_contributed_confirm(None, false, None, cx);
        }
    }

    pub(crate) fn release_contributed_confirm(&mut self, cx: &mut App) {
        if let Some(confirm) = self.contributions.confirm.active.take() {
            defer_confirm_result(confirm, false, cx);
        }
    }

    pub(crate) fn settle_contributed_confirm(
        &mut self,
        expected_seq: Option<u64>,
        confirmed: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if let Some(seq) = expected_seq
            && !self
                .contributions
                .confirm
                .active
                .as_ref()
                .is_some_and(|c| c.seq == seq)
        {
            return;
        }
        let Some(mut confirm) = self.contributions.confirm.active.take() else {
            return;
        };
        let builtin_preempt = self.has_builtin_modal_excluding_confirm(cx);
        let still_valid = !self.contributions.confirm.window_closed
            && confirm.scope_key == self.current_confirm_scope_key()
            && !builtin_preempt
            && self.active_confirm_workspace_accessible();
        let outcome = confirmed && still_valid;
        if still_valid
            && let Some(window) = window
            && let Some(prev) = confirm.restore_focus.take()
        {
            window.focus(&prev, cx);
        } else if builtin_preempt
            && self.modal_return_focus.is_none()
            && let Some(prev) = confirm.restore_focus.take()
        {
            self.modal_return_focus = Some(prev);
        }
        defer_confirm_result(confirm, outcome, cx);
    }

    pub(crate) fn capture_contributed_confirm_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(confirm) = self.contributions.confirm.active.as_ref() else {
            return false;
        };
        let seq = confirm.seq;
        if confirm.needs_focus
            && event.keystroke.key == "escape"
            && !event.keystroke.modifiers.modified()
            && !event.is_held
            && !window.has_marked_text(cx)
        {
            window.prevent_default();
            cx.stop_propagation();
            self.settle_contributed_confirm(Some(seq), false, Some(window), cx);
            cx.notify();
            return true;
        }
        match confirm_key(&confirm.focus, true, event, window, cx) {
            Some(ConfirmKey::Dismiss) => {
                self.settle_contributed_confirm(Some(seq), false, Some(window), cx);
                cx.notify();
            }
            Some(ConfirmKey::Confirm) => {
                self.settle_contributed_confirm(Some(seq), true, Some(window), cx);
                cx.notify();
            }
            None => {}
        }
        true
    }

    pub(crate) fn render_contributed_confirm(
        &mut self,
        viewport: (f32, f32),
        palette: DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let confirm = self.contributions.confirm.active.as_mut()?;
        if confirm.needs_focus {
            confirm.restore_focus = window.focused(cx);
            window.focus(confirm.focus.initial(true), cx);
            confirm.needs_focus = false;
        }
        let seq = confirm.seq;
        let id = confirm.spec.id;
        let title = confirm.spec.title.clone();
        let body = confirm.spec.body.clone();
        let confirm_label = confirm.spec.confirm_label.clone();
        let cancel_label = confirm.spec.cancel_label.clone();
        let destructive = confirm.spec.destructive;
        let focus = confirm.focus.clone();
        let scroll = &confirm.scroll;

        let shell_dismiss = cx.weak_entity();
        let dismiss: ConfirmAction = Rc::new(move |window, cx| {
            if let Some(entity) = shell_dismiss.upgrade() {
                entity.update(cx, |shell, cx| {
                    shell.settle_contributed_confirm(Some(seq), false, Some(window), cx);
                    cx.notify();
                });
            }
        });
        let shell_confirm = cx.weak_entity();
        let accept: ConfirmAction = Rc::new(move |window, cx| {
            if let Some(entity) = shell_confirm.upgrade() {
                entity.update(cx, |shell, cx| {
                    shell.settle_contributed_confirm(Some(seq), true, Some(window), cx);
                    cx.notify();
                });
            }
        });

        let ids = ConfirmIds {
            dialog: id,
            close: "desktop.contrib.confirm.close",
            cancel: "desktop.contrib.confirm.cancel",
            confirm: "desktop.contrib.confirm.confirm",
            close_icon: ui::snap_id!("{id}.close_icon"),
            title: ui::snap_id!("{id}.title"),
            body: ui::snap_id!("{id}.body"),
            description: ui::snap_id!("{id}.description"),
        };
        let snaps = ConfirmSnapshots {
            dialog: ui::snap_id!("{id}"),
            close: ui::snap_id!("{id}.close"),
            cancel: ui::snap_id!("{id}.cancel"),
            confirm: ui::snap_id!("{id}.confirm"),
        };

        let card = ConfirmModal {
            ids,
            title,
            description: body,
            confirm_label,
            language: self.state.locale().code(),
            writable: true,
            focus: &focus,
            scroll,
            entity: cx.entity_id(),
            viewport,
            theme: self.state.theme,
            palette,
            dismiss: Rc::clone(&dismiss),
            confirm: accept,
        }
        .render_styled(destructive, cancel_label, Some(snaps), Some(window));

        let layer = div()
            .id(("desktop.contrib.confirm.layer", seq))
            .on_key_down(cx.listener(move |shell, event: &KeyDownEvent, window, cx| {
                let _ = shell.capture_contributed_confirm_key(event, window, cx);
            }));

        Some(float_confirm(
            layer,
            "desktop.contrib.confirm.backdrop",
            card,
            (palette, window.viewport_size()),
            (&dismiss, false),
        ))
    }
}
