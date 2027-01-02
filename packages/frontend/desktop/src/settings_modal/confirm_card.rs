//! Confirmation overlays for workspace deletion and archived backup deletion in `SettingsModal`.

use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    AnyElement, App, Div, Entity, InteractiveElement, IntoElement as _, KeyDownEvent,
    ParentElement as _, SharedString, Stateful, Styled as _, Window, div, px,
};
#[cfg(not(target_arch = "wasm32"))]
use ui::{FocusHandle, FontWeight, Hsla, StatefulInteractiveElement as _};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;
#[cfg(not(target_arch = "wasm32"))]
use ui_tokens::{Rgba, icons};

#[cfg(not(target_arch = "wasm32"))]
use super::backup_page::{BackupDeletePrompt, BackupPanelState, confirm_permanent_delete};
use super::{
    pages::Page,
    workspace_pages::{
        DeleteWorkspacePrompt, confirm_delete_or_leave, delete_workspace_prompt_matches,
    },
};
use crate::{
    DesktopPalette,
    cloud::input::CloudTextInput,
    confirm_modal::{
        ConfirmAction, ConfirmIds, ConfirmKey, ConfirmModal, ConfirmSnapshots, confirm_key,
        float_confirm,
    },
    workbench::DesktopShellView,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::{
    confirm_modal::ConfirmFocus, rgba_to_hsla, theme_color, theme_shadow, theme_tokens_for,
};

#[cfg(not(target_arch = "wasm32"))]
struct ConfirmCardIds {
    dialog: &'static str,
    dialog_snap: ui::SnapshotId,
    footer_snap: ui::SnapshotId,
    close: &'static str,
    close_snap: ui::SnapshotId,
    close_icon: ui::SnapshotId,
    title: ui::SnapshotId,
    description: ui::SnapshotId,
    cancel: &'static str,
    cancel_snap: ui::SnapshotId,
    confirm: &'static str,
    confirm_snap: ui::SnapshotId,
}

#[cfg(not(target_arch = "wasm32"))]
struct ConfirmCardSpec<'a> {
    ids: ConfirmCardIds,
    title: &'a str,
    description: String,
    cancel_label: &'static str,
    confirm_label: &'static str,
    close_label: &'static str,
    writable: bool,
    buttons: &'a ConfirmFocus,
    dismiss: ConfirmAction,
    accept: ConfirmAction,
}

#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
fn confirm_action_button(
    id: &'static str,
    snap: ui::SnapshotId,
    label: &'static str,
    colors: (Hsla, Hsla, DesktopPalette),
    handle: &FocusHandle,
    enabled: bool,
    window: &Window,
    action: ConfirmAction,
) -> Stateful<Div> {
    let (fill, text, palette) = colors;
    let focused = enabled && handle.is_focused(window);
    // Keep the focus handle mounted while locked so key events stay inside the confirmation layer.
    let mut btn = div()
        .id(id)
        .snapshot(snap, None)
        .snapshot_text(label)
        .snapshot_focused(focused)
        .track_focus(handle)
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .justify_center()
        .h(px(28.0))
        .px(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if focused {
            palette.accent
        } else {
            palette.border
        })
        .bg(fill)
        .text_color(text)
        .text_size(px(12.0))
        .line_height(px(20.0))
        .font_weight(FontWeight::MEDIUM)
        .child(label);
    if enabled {
        btn = btn
            .tab_index(0)
            .cursor_pointer()
            .hover(move |s| s.bg(fill.blend(palette.hover_overlay)))
            .on_click(move |_, w, a| {
                a.stop_propagation();
                action(w, a);
            });
    } else {
        btn = btn.opacity(0.5);
    }
    btn
}

#[cfg(not(target_arch = "wasm32"))]
fn render_confirm_card(
    spec: ConfirmCardSpec<'_>,
    palette: DesktopPalette,
    mode: ThemeMode,
    window: &Window,
) -> Stateful<Div> {
    let tokens = theme_tokens_for(mode);
    let panel_bg = rgba_to_hsla(tokens.background_overlay_panel);
    let secondary = theme_color(
        tokens,
        "--affine-v2-button-secondary",
        Rgba::new(255, 255, 255, 255),
    );
    let danger_fill = theme_color(
        tokens,
        "--affine-v2-button-error",
        Rgba::new(237, 63, 63, 255),
    );
    let ids = spec.ids;
    let mut close_btn = div()
        .id(ids.close)
        .snapshot(ids.close_snap, None)
        .snapshot_text(spec.close_label)
        .snapshot_focused(spec.writable && spec.buttons.close.is_focused(window))
        .track_focus(&spec.buttons.close)
        .absolute()
        .top(px(22.0))
        .right(px(20.0))
        .size(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0));
    if spec.writable {
        let close_dismiss = spec.dismiss.clone();
        close_btn = close_btn
            .tab_index(0)
            .cursor_pointer()
            .hover(move |s| s.bg(panel_bg.blend(palette.hover_overlay)))
            .on_click(move |_, w, a| {
                a.stop_propagation();
                close_dismiss(w, a);
            });
    } else {
        close_btn = close_btn.opacity(0.5);
    }
    let close_btn = close_btn.child(
        ui::svg()
            .snapshot(ids.close_icon, None)
            .data(icons::CLOSE.svg.as_bytes())
            .size(px(20.0))
            .text_color(palette.text_secondary),
    );
    let mut footer = div()
        .snapshot(ids.footer_snap, None)
        .flex()
        .flex_wrap()
        .flex_shrink(0.0)
        .pt(px(32.0))
        .gap(px(20.0))
        .child(confirm_action_button(
            ids.cancel,
            ids.cancel_snap,
            spec.cancel_label,
            (panel_bg.blend(secondary), palette.text_primary, palette),
            &spec.buttons.cancel,
            spec.writable,
            window,
            spec.dismiss,
        ))
        .child(confirm_action_button(
            ids.confirm,
            ids.confirm_snap,
            spec.confirm_label,
            (danger_fill, ui::white(), palette),
            &spec.buttons.confirm,
            spec.writable,
            window,
            spec.accept,
        ));
    footer.style().justify_content = Some(ui::JustifyContent::FlexEnd);
    let viewport = window.viewport_size();
    let max_h = (f32::from(viewport.height) - 32.0).max(0.0);
    let title_owned = spec.title.to_owned();
    let mut card = div()
        .id(ids.dialog)
        .snapshot(ids.dialog_snap, Some(ui::snap_id!("desktop.shell.root")))
        .snapshot_text(title_owned.clone())
        .relative()
        .w(px((f32::from(viewport.width) - 20.0).clamp(0.0, 480.0)))
        .min_h(px(194.0_f32.min(max_h)))
        .overflow_hidden()
        .flex()
        .flex_col()
        .px(px(24.0))
        .py(px(20.0))
        .rounded(px(12.0))
        .bg(panel_bg)
        .shadow(theme_shadow(mode, "--affine-popover-shadow"))
        .text_color(palette.text_primary)
        .occlude()
        .child(close_btn)
        .child(
            div()
                .snapshot(ids.title, None)
                .snapshot_text(title_owned.clone())
                .mr(px(24.0))
                .mb(px(12.0))
                .text_size(px(18.0))
                .line_height(px(26.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title_owned),
        )
        .child(
            div()
                .snapshot(ids.description, None)
                .snapshot_text(spec.description.clone())
                .text_size(px(14.0))
                .line_height(px(22.0))
                .child(spec.description),
        )
        .child(footer);
    card.style().max_size.height = Some(px(max_h).into());
    card
}

#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
fn render_locked_workspace_delete_card(
    title: &str,
    description: String,
    cancel_label: &'static str,
    lang: &str,
    buttons: &ConfirmFocus,
    dismiss: ConfirmAction,
    accept: ConfirmAction,
    palette: DesktopPalette,
    mode: ThemeMode,
    window: &Window,
) -> Stateful<Div> {
    let locale = Locale::parse(lang);
    let close_label = Key::SettingsGeneralClose.t(locale);
    render_confirm_card(
        ConfirmCardSpec {
            ids: ConfirmCardIds {
                dialog: "delete-ws-confirm",
                dialog_snap: ui::snap_id!("desktop.settings.delete_workspace_confirm"),
                footer_snap: ui::snap_id!("desktop.settings.delete_workspace_confirm.footer"),
                close: "delete-ws-confirm-close",
                close_snap: ui::snap_id!("desktop.settings.delete_workspace_confirm.close"),
                close_icon: ui::snap_id!("desktop.settings.delete_workspace_confirm.close.icon"),
                title: ui::snap_id!("desktop.settings.delete_workspace_confirm.title"),
                description: ui::snap_id!("desktop.settings.delete_workspace_confirm.description"),
                cancel: "delete-ws-confirm-cancel",
                cancel_snap: ui::snap_id!("desktop.settings.delete_workspace_confirm.cancel"),
                confirm: "delete-ws-confirm-confirm",
                confirm_snap: ui::snap_id!("desktop.settings.delete_workspace_confirm.confirm"),
            },
            title,
            description,
            cancel_label,
            confirm_label: Key::SettingsBackupDeleting.t(locale),
            close_label,
            writable: false,
            buttons,
            dismiss,
            accept,
        },
        palette,
        mode,
        window,
    )
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn render_backup_delete_confirm_overlay(
    prompt: &Entity<BackupDeletePrompt>,
    state: &Entity<BackupPanelState>,
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    mode: ThemeMode,
    window: &mut Window,
    app: &mut App,
) -> Option<AnyElement> {
    let lang = shell.read(app).state().display_language.clone();
    let locale = Locale::parse(&lang);
    let cancel_label = Key::SettingsGeneralCancel.t(locale);
    let close_label = Key::SettingsGeneralClose.t(locale);
    let (writable, initial, deleting) = {
        let modal = prompt.read(app);
        if !modal.open {
            return None;
        }
        let _ = modal.target.as_ref()?;
        let writable = !modal.deleting;
        let initial = modal
            .needs_focus
            .take()
            .then(|| modal.buttons.initial(writable).clone());
        (writable, initial, modal.deleting)
    };
    if let Some(handle) = initial {
        window.focus(&handle, app);
    }
    let modal = prompt.read(app);
    let (p1, p2, s2, sh2) = (
        prompt.downgrade(),
        prompt.downgrade(),
        state.downgrade(),
        shell.downgrade(),
    );
    let dismiss: ConfirmAction = Rc::new(move |w, a| {
        if let Some(p) = p1.upgrade() {
            BackupDeletePrompt::close(&p, w, a);
        }
    });
    let accept: ConfirmAction = Rc::new(move |w, a| {
        if let (Some(p), Some(s), Some(sh)) = (p2.upgrade(), s2.upgrade(), sh2.upgrade()) {
            confirm_permanent_delete(&p, &s, &sh, w, a);
        }
    });
    let card = render_confirm_card(
        ConfirmCardSpec {
            ids: ConfirmCardIds {
                dialog: "backup-delete-confirm",
                dialog_snap: ui::snap_id!("desktop.settings.backup.delete_confirm"),
                footer_snap: ui::snap_id!("desktop.settings.backup.delete_confirm.footer"),
                close: "backup-delete-confirm-close",
                close_snap: ui::snap_id!("desktop.settings.backup.delete_confirm.close"),
                close_icon: ui::snap_id!("desktop.settings.backup.delete_confirm.close.icon"),
                title: ui::snap_id!("desktop.settings.backup.delete_confirm.title"),
                description: ui::snap_id!("desktop.settings.backup.delete_confirm.description"),
                cancel: "backup-delete-confirm-cancel",
                cancel_snap: ui::snap_id!("desktop.settings.backup.delete_confirm.cancel"),
                confirm: "backup-delete-confirm-confirm",
                confirm_snap: ui::snap_id!("desktop.settings.backup.delete_confirm.confirm"),
            },
            title: Key::SettingsBackupDeleteTitle.t(locale),
            description: Key::SettingsBackupDeleteWarning.t(locale).to_owned(),
            cancel_label,
            confirm_label: if deleting {
                Key::SettingsBackupDeleting.t(locale)
            } else {
                Key::SettingsBackupConfirm.t(locale)
            },
            close_label,
            writable,
            buttons: &modal.buttons,
            dismiss: dismiss.clone(),
            accept,
        },
        palette,
        mode,
        window,
    );
    let viewport = window.viewport_size();
    let (kp, ks, ksh) = (prompt.downgrade(), state.downgrade(), shell.downgrade());
    let layer = div()
        .id("backup-delete-confirm-layer")
        .track_focus(&modal.focus)
        .capture_key_down(move |event, w, a| {
            let Some(prompt) = kp.upgrade() else {
                return;
            };
            let deleting = prompt.read(a).deleting;
            let key = (!deleting)
                .then(|| confirm_key(&prompt.read(a).buttons.clone(), true, event, w, a))
                .flatten();
            match key {
                Some(ConfirmKey::Dismiss) => BackupDeletePrompt::close(&prompt, w, a),
                Some(ConfirmKey::Confirm) => {
                    if let (Some(state), Some(shell)) = (ks.upgrade(), ksh.upgrade()) {
                        confirm_permanent_delete(&prompt, &state, &shell, w, a);
                    }
                }
                None if !deleting && event.keystroke.key != "tab" => return,
                None => {}
            }
            w.prevent_default();
            a.stop_propagation();
        });
    Some(float_confirm(
        layer,
        "backup-delete-confirm-backdrop",
        card,
        (palette, viewport),
        (&dismiss, false),
    ))
}

pub(super) fn render_delete_confirm_overlay(
    prompt: &Entity<DeleteWorkspacePrompt>,
    selection: &Entity<Page>,
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    mode: ThemeMode,
    window: &mut Window,
    app: &mut App,
) -> Option<AnyElement> {
    let (deleting, leave, target_ws_id, open_seq, needs_focus) = {
        let state = prompt.read(app);
        if !state.open {
            return None;
        }
        (
            state.deleting,
            state.leave,
            state.target_ws_id.clone(),
            state.open_seq,
            state.needs_focus.take(),
        )
    };
    let still_valid =
        delete_workspace_prompt_matches(shell.read(app), target_ws_id.as_deref(), leave);
    if !deleting && !still_valid {
        DeleteWorkspacePrompt::force_close(prompt, window, app);
        return None;
    }
    let writable = still_valid && !deleting;
    let (lang, locale, ws_id, ws_name) = {
        let shell_read = shell.read(app);
        let lang = shell_read.state().display_language.clone();
        let locale = Locale::parse(&lang);
        let active = shell_read.state.store.active_workspace();
        (lang, locale, active.id.clone(), active.name.clone())
    };
    let expected_name = if ws_name.trim().is_empty() {
        Key::ShellWorkbenchUntitled.t(locale).to_owned()
    } else {
        ws_name.clone()
    };

    let name_input = (!leave).then(|| {
        let key = ui::ElementId::Name(SharedString::new_static("delete-ws-confirm-input"));
        let input = window.use_keyed_state(key.clone(), app, |_, cx| {
            CloudTextInput::new(
                key,
                ui::snap_id!("desktop.settings.delete_workspace_confirm.input"),
                "",
                "Please type workspace name to confirm",
                false,
                palette,
                cx,
            )
        });
        let seen_seq = window.use_keyed_state(
            ui::ElementId::Name(SharedString::new_static("delete-ws-confirm-open-seq")),
            app,
            |_, _| std::cell::Cell::new(0u64),
        );
        if seen_seq.read(app).get() != open_seq {
            seen_seq.read(app).set(open_seq);
            input.update(app, |field, cx| {
                field.clear();
                cx.notify();
            });
        }
        let (p_sub, sel_sub, sh_sub) =
            (prompt.downgrade(), selection.downgrade(), shell.downgrade());
        let expected_submit = expected_name.clone();
        let ws_id_submit = ws_id.clone();
        let sh_edit = shell.downgrade();
        input.update(app, |field, _| {
            field.sync_sign_in(
                !writable,
                palette,
                "Please type workspace name to confirm",
                false,
                Rc::new(move |value, window, app| {
                    // `CloudTextInput::submission()` already guarantees `!disabled && !is_composing()`;
                    // never call `input.read(app)` here because `on_submit` runs inside `CloudTextInput::update`.
                    if let (Some(prompt), Some(selection), Some(shell)) =
                        (p_sub.upgrade(), sel_sub.upgrade(), sh_sub.upgrade())
                    {
                        let prompt_state = prompt.read(app);
                        let target_ok = prompt_state.target_ws_id.as_deref()
                            == Some(ws_id_submit.as_str())
                            && !prompt_state.leave
                            && !prompt_state.deleting;
                        let shell_ok = delete_workspace_prompt_matches(
                            shell.read(app),
                            Some(ws_id_submit.as_str()),
                            false,
                        );
                        if target_ok && shell_ok && value == expected_submit {
                            confirm_delete_or_leave(
                                &prompt, &selection, &shell, false, window, app,
                            );
                        } else if !prompt.read(app).deleting && (!target_ok || !shell_ok) {
                            DeleteWorkspacePrompt::force_close(&prompt, window, app);
                        }
                    }
                }),
                Rc::new(move |_, _, app| {
                    if let Some(shell) = sh_edit.upgrade() {
                        shell.update(app, |_, cx| cx.notify());
                    }
                }),
            );
        });
        input
    });

    let name_matches = match &name_input {
        Some(input) => {
            let field = input.read(app);
            !field.is_composing() && field.text() == expected_name
        }
        None => true,
    };
    let can_confirm = writable && name_matches;
    let input_focus = name_input
        .as_ref()
        .map(|input| input.read(app).focus().clone());
    if needs_focus {
        let initial = input_focus
            .clone()
            .unwrap_or_else(|| prompt.read(app).buttons.initial(can_confirm).clone());
        // Re-apply after `DesktopShellView::update_shell_focus` resets unmounted modal sub-focus.
        window.focus(&initial, app);
    }

    let p_dismiss = prompt.downgrade();
    let dismiss: ConfirmAction = Rc::new(move |window, app| {
        if let Some(prompt) = p_dismiss.upgrade() {
            DeleteWorkspacePrompt::close(&prompt, window, app);
        }
    });
    let (p_acc, sel_acc, sh_acc) = (prompt.downgrade(), selection.downgrade(), shell.downgrade());
    let acc_input = name_input.clone();
    let acc_expected = expected_name.clone();
    let acc_ws_id = ws_id.clone();
    let accept: ConfirmAction = Rc::new(move |window, app| {
        if let (Some(prompt), Some(selection), Some(shell)) =
            (p_acc.upgrade(), sel_acc.upgrade(), sh_acc.upgrade())
        {
            let (is_leave, deleting, target_ok) = {
                let state = prompt.read(app);
                (
                    state.leave,
                    state.deleting,
                    state.target_ws_id.as_deref() == Some(acc_ws_id.as_str()),
                )
            };
            let still_writable = !deleting
                && target_ok
                && delete_workspace_prompt_matches(
                    shell.read(app),
                    Some(acc_ws_id.as_str()),
                    is_leave,
                );
            let live_matches = is_leave
                || acc_input.as_ref().is_some_and(|input| {
                    let field = input.read(app);
                    !field.is_composing() && field.text() == acc_expected
                });
            if still_writable && live_matches {
                confirm_delete_or_leave(&prompt, &selection, &shell, is_leave, window, app);
            } else if !deleting && !still_writable {
                DeleteWorkspacePrompt::force_close(&prompt, window, app);
            }
        }
    });
    let (kp, ksel, ksh) = (prompt.downgrade(), selection.downgrade(), shell.downgrade());
    let key_input = name_input.clone();
    let key_expected = expected_name.clone();
    let key_ws_id = ws_id.clone();
    let keys = move |event: &KeyDownEvent, window: &mut Window, app: &mut App| {
        let Some(prompt) = kp.upgrade() else {
            return;
        };
        if prompt.read(app).deleting {
            window.prevent_default();
            app.stop_propagation();
            return;
        }
        let input_focused = input_focus
            .as_ref()
            .is_some_and(|focus| focus.is_focused(window));
        if event.keystroke.key == "escape" {
            if input_focused
                && key_input
                    .as_ref()
                    .is_some_and(|input| input.read(app).is_composing())
            {
                return;
            }
            DeleteWorkspacePrompt::close(&prompt, window, app);
            window.prevent_default();
            app.stop_propagation();
            return;
        }
        let Some(shell) = ksh.upgrade() else {
            return;
        };
        let (is_leave, target_ok) = {
            let state = prompt.read(app);
            (
                state.leave,
                state.target_ws_id.as_deref() == Some(key_ws_id.as_str()),
            )
        };
        let matches = is_leave
            || key_input.as_ref().is_some_and(|input| {
                let field = input.read(app);
                !field.is_composing() && field.text() == key_expected
            });
        let writable = target_ok
            && delete_workspace_prompt_matches(shell.read(app), Some(key_ws_id.as_str()), is_leave)
            && matches;
        let buttons = prompt.read(app).buttons.clone();
        if let Some(ref input_fh) = input_focus {
            let modifiers = &event.keystroke.modifiers;
            if event.keystroke.key == "tab"
                && modifiers.number_of_modifiers() == u8::from(modifiers.shift)
            {
                if input_focused
                    && key_input
                        .as_ref()
                        .is_some_and(|input| input.read(app).is_composing())
                {
                    return;
                }
                let stops = [&buttons.close, input_fh, &buttons.cancel, &buttons.confirm];
                let len = if writable { 4 } else { 3 };
                let current = stops[..len].iter().position(|stop| stop.is_focused(window));
                let next = match (current, modifiers.shift) {
                    (Some(index), true) => (index + len - 1) % len,
                    (Some(index), false) => (index + 1) % len,
                    (None, true) => len - 1,
                    (None, false) => 0,
                };
                window.focus(stops[next], app);
                window.prevent_default();
                app.stop_propagation();
                return;
            }
            if input_focused {
                return;
            }
        }
        match confirm_key(&buttons, writable, event, window, app) {
            Some(ConfirmKey::Dismiss) => {
                DeleteWorkspacePrompt::close(&prompt, window, app);
                window.prevent_default();
                app.stop_propagation();
            }
            Some(ConfirmKey::Confirm) => {
                if let Some(selection) = ksel.upgrade() {
                    confirm_delete_or_leave(&prompt, &selection, &shell, is_leave, window, app);
                }
                window.prevent_default();
                app.stop_propagation();
            }
            None if event.keystroke.key == "tab" => {
                window.prevent_default();
                app.stop_propagation();
            }
            None => {}
        }
    };
    let state = prompt.read(app);
    let viewport = window.viewport_size();
    #[cfg(not(target_arch = "wasm32"))]
    let locked_card = deleting.then(|| {
        render_locked_workspace_delete_card(
            Key::SettingsGeneralDeleteWorkspaceTitle.t(locale),
            crate::locale_format::delete_workspace_confirm_description(locale, &expected_name),
            Key::SettingsGeneralCancel.t(locale),
            &lang,
            &state.buttons,
            dismiss.clone(),
            accept.clone(),
            palette,
            mode,
            window,
        )
    });
    #[cfg(target_arch = "wasm32")]
    let locked_card: Option<Stateful<Div>> = None;
    let card = locked_card.unwrap_or_else(|| {
        let modal = ConfirmModal {
            ids: ConfirmIds {
                dialog: "delete-ws-confirm",
                close: "delete-ws-confirm-close",
                cancel: "delete-ws-confirm-cancel",
                confirm: "delete-ws-confirm-confirm",
                close_icon: ui::snap_id!("desktop.settings.delete_workspace_confirm.close.icon"),
                title: ui::snap_id!("desktop.settings.delete_workspace_confirm.title"),
                body: ui::snap_id!("desktop.settings.delete_workspace_confirm.body"),
                description: ui::snap_id!("desktop.settings.delete_workspace_confirm.description"),
            },
            title: if leave {
                Key::SettingsCloudLeaveTitle.t(locale).into()
            } else {
                Key::SettingsGeneralDeleteWorkspaceTitle.t(locale).into()
            },
            description: if leave {
                Key::SettingsCloudLeaveWorkspaceDesc.t(locale).into()
            } else {
                crate::locale_format::delete_workspace_confirm_description(locale, &expected_name)
                    .into()
            },
            confirm_label: if leave {
                Key::SettingsCloudLeave.t(locale).into()
            } else {
                Key::SettingsGeneralDelete.t(locale).into()
            },
            language: &lang,
            writable: can_confirm,
            focus: &state.buttons,
            scroll: &state.scroll,
            entity: shell.entity_id(),
            viewport: (viewport.width.into(), viewport.height.into()),
            theme: mode,
            palette,
            dismiss: dismiss.clone(),
            confirm: accept,
        };
        let snaps = ConfirmSnapshots {
            dialog: ui::snap_id!("desktop.settings.delete_workspace_confirm"),
            close: ui::snap_id!("desktop.settings.delete_workspace_confirm.close"),
            cancel: ui::snap_id!("desktop.settings.delete_workspace_confirm.cancel"),
            confirm: ui::snap_id!("desktop.settings.delete_workspace_confirm.confirm"),
        };
        match name_input {
            Some(input) => modal.render_with_snapshots_and_content(
                snaps,
                div().pt(px(12.0)).child(input).into_any_element(),
                Some(window),
            ),
            None => modal.render_with_snapshots(snaps, Some(window)),
        }
    });
    let layer = div()
        .id("delete-ws-confirm-layer")
        .track_focus(&state.focus)
        .capture_key_down(keys);
    Some(float_confirm(
        layer,
        "delete-ws-confirm-backdrop",
        card,
        (palette, viewport),
        (&dismiss, false),
    ))
}
