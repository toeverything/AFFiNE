//! Account storage quota bar and signed-in session / device management panel.

use std::{cell::Cell, rc::Rc};

use affine_client::{
    auth::AccountAccess,
    remote::{Quota, SessionInfo},
};
use affine_store::AccountScope;
use blocksuite_editor::block_flow::civil_from_days;
use ui::{
    App, Div, Entity, FocusHandle, FontWeight, InteractiveElement, KeyDownEvent, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use ui_tokens::ThemeMode;

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, focus_stop, focus_stop_named, section},
    i18n::RowStrings,
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    cloud::AccountSecurityState,
    cloud::view::action_button,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, OverlayScroll,
        confirm_key, float_confirm,
    },
    workbench::DesktopShellView,
};

pub(super) struct RevokeSessionTarget {
    pub(super) scope: AccountScope,
    pub(super) session_id: String,
    pub(super) device_label: String,
    pub(super) is_current: bool,
}

pub(super) struct RevokeSessionPrompt {
    pub(super) target: Option<RevokeSessionTarget>,
    pub(super) needs_focus: Cell<bool>,
    pub(super) focus: FocusHandle,
    pub(super) buttons: ConfirmFocus,
    pub(super) scroll: OverlayScroll,
    pub(super) opener: Option<FocusHandle>,
}

impl RevokeSessionPrompt {
    pub(super) fn keyed(window: &mut Window, app: &mut App) -> Entity<Self> {
        window.use_keyed_state(
            "desktop.settings.account.revoke_session.prompt",
            app,
            |_, cx| Self {
                target: None,
                needs_focus: Cell::new(false),
                focus: cx.focus_handle(),
                buttons: ConfirmFocus::new(cx),
                scroll: OverlayScroll::default(),
                opener: None,
            },
        )
    }

    pub(super) fn open(
        prompt: &Entity<Self>,
        target: RevokeSessionTarget,
        opener: FocusHandle,
        window: &mut Window,
        app: &mut App,
    ) {
        let initial = prompt.update(app, |state, cx| {
            state.target = Some(target);
            state.needs_focus.set(true);
            state.opener = Some(opener);
            state.scroll = OverlayScroll::default();
            cx.notify();
            state.buttons.initial(true).clone()
        });
        window.focus(&initial, app);
    }

    pub(super) fn close(prompt: &Entity<Self>, window: &mut Window, app: &mut App) {
        let opener = prompt.update(app, |state, cx| {
            state.target = None;
            state.needs_focus.set(false);
            cx.notify();
            state.opener.take()
        });
        if let Some(handle) = opener {
            window.focus(&handle, app);
        }
    }
}

pub(super) fn format_quota_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let val = bytes as f64;
    if val >= GB {
        format!("{:.2} GB", val / GB)
    } else if val >= MB {
        format!("{:.1} MB", val / MB)
    } else if val >= KB {
        format!("{:.1} KB", val / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_session_expiry(t: &RowStrings, expires_at_ms: Option<i64>) -> String {
    let Some(ms) = expires_at_ms else {
        return t.active_session.to_owned();
    };
    let day = ms.div_euclid(86_400_000);
    let rem_ms = ms.rem_euclid(86_400_000);
    let hour = rem_ms / 3_600_000;
    let minute = (rem_ms % 3_600_000) / 60_000;
    let (year, month, dom) = civil_from_days(day);
    t.expires.replace(
        "{date}",
        &format!("{year:04}-{month:02}-{dom:02} {hour:02}:{minute:02}"),
    )
}

/// Kick off initial quota and session fetches once per active account while inside Account page.
pub(super) fn ensure_loaded(shell: &Entity<DesktopShellView>, scope: &AccountScope, app: &mut App) {
    let (need_quota, need_sessions, need_sign_in) = {
        let view = shell.read(app);
        if !view.cloud_available() || view.cloud.access(scope) != AccountAccess::Active {
            return;
        }
        let sec = view.cloud.account_security.get(scope);
        let need_quota =
            sec.is_none_or(|s| !s.quota_loading && s.quota.is_none() && s.quota_error.is_none());
        let need_sessions = sec.is_none_or(|s| {
            !s.sessions_loading && !s.sessions_loaded && s.sessions_error.is_none()
        });
        let need_sign_in =
            view.cloud.settings.accounts.get(scope).is_none_or(|s| {
                s.sign_in.is_none() && !s.sign_in_loading && s.sign_in_error.is_none()
            });
        (need_quota, need_sessions, need_sign_in)
    };
    if need_quota || need_sessions || need_sign_in {
        let s = scope.clone();
        shell.update(app, |view, cx| {
            view.fetch_account_security(s, need_quota, need_sessions, need_sign_in, cx)
        });
    }
}

pub(super) fn retry_button(
    retry_id: &'static str,
    label: &'static str,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    action: impl Fn(&mut App) + 'static,
) -> ui::Stateful<ui::Div> {
    let stop = focus_stop(retry_id, stops, window, app);
    let focused = stop.handle.is_focused(window);
    let keyboard = window.last_input_was_keyboard();
    let down_focus = stop.handle.clone();
    let action = Rc::new(action);
    let click_action = Rc::clone(&action);
    let key_stop = stop.clone();
    let mut button = action_button(retry_id, label, palette, false, false)
        .track_focus(&stop.handle)
        .snapshot_focused(focused)
        .relative()
        .on_mouse_down(MouseButton::Left, move |_, window, app| {
            window.focus(&down_focus, app);
        })
        .on_click(move |_, _, app| click_action(app))
        .on_key_down(move |event, window, app| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !event.keystroke.modifiers.modified()
            {
                key_stop.reveal(window);
                action(app);
                window.prevent_default();
                app.stop_propagation();
            }
        })
        .child(stop.probe());
    if focused && keyboard {
        button = button.border_color(palette.accent);
    }
    button
}

impl SettingsModal {
    pub(super) fn account_storage_section(
        &self,
        scope: &AccountScope,
        sec: Option<&AccountSecurityState>,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let strings = super::i18n::strings_for(&self.shell.read(app).state().display_language);
        let (t, retry_label) = (strings.rows, strings.cloud.retry);
        let loading = sec.is_some_and(|s| s.quota_loading);
        let error = sec.and_then(|s| s.quota_error.as_deref());
        let quota = sec.and_then(|s| s.quota.as_ref());

        let content = if loading && quota.is_none() {
            div()
                .snapshot(
                    ui::snap_id!("desktop.settings.account.quota.loading"),
                    Some(MODAL_ID),
                )
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(t.quota_loading)
        } else if let Some(err) = error.filter(|_| quota.is_none()) {
            let weak = self.shell.downgrade();
            let retry_scope = scope.clone();
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .snapshot(
                    ui::snap_id!("desktop.settings.account.quota.error"),
                    Some(MODAL_ID),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_size(px(13.0))
                        .text_color(palette.danger)
                        .child(t.quota_failed.replace("{reason}", err)),
                )
                .child(retry_button(
                    "desktop.settings.account.quota.retry",
                    retry_label,
                    palette,
                    stops,
                    window,
                    app,
                    move |app| {
                        let s = retry_scope.clone();
                        let _ = weak.update(app, |view, cx| view.fetch_account_quota(s, cx));
                    },
                ))
        } else if let Some(Quota {
            storage_used_bytes,
            storage_limit_bytes,
        }) = quota
        {
            let used_label = format_quota_bytes(*storage_used_bytes);
            let (summary, ratio) = match storage_limit_bytes {
                Some(limit) if *limit > 0 => {
                    let pct = ((*storage_used_bytes as f64) / (*limit as f64)).clamp(0.0, 1.0);
                    (
                        format!("{used_label} / {}", format_quota_bytes(*limit)),
                        pct as f32,
                    )
                }
                _ => (t.used.replace("{used}", &used_label), 0.0_f32),
            };
            let bar_fill = if ratio >= 0.9 {
                palette.danger
            } else {
                palette.accent
            };
            div()
                .snapshot(
                    ui::snap_id!("desktop.settings.account.quota"),
                    Some(MODAL_ID),
                )
                .snapshot_text(summary.clone())
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(div().font_weight(FontWeight::MEDIUM).child(t.cloud_storage))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .whitespace_nowrap()
                                .child(summary),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(6.0))
                        .rounded(px(3.0))
                        .bg(palette.bg_pill)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(ui::relative(ratio))
                                .rounded(px(3.0))
                                .bg(bar_fill),
                        ),
                )
        } else {
            div()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(t.quota_unavailable)
        };

        section(Some(t.storage), [content], palette)
    }

    pub(super) fn account_devices_section(
        &self,
        scope: &AccountScope,
        current_session_id: Option<&str>,
        sec: Option<&AccountSecurityState>,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let strings = super::i18n::strings_for(&self.shell.read(app).state().display_language);
        let (t, retry_label) = (strings.rows, strings.cloud.retry);
        let loading = sec.is_some_and(|s| s.sessions_loading);
        let error = sec.and_then(|s| s.sessions_error.as_deref());
        let sessions = sec.map(|s| s.sessions.as_slice()).unwrap_or(&[]);
        let loaded = sec.is_some_and(|s| s.sessions_loaded);
        let revoking = sec.and_then(|s| s.revoking_session_id.as_deref());

        let mut rows: Vec<Div> = Vec::new();
        if loading && !loaded {
            rows.push(
                div()
                    .snapshot(
                        ui::snap_id!("desktop.settings.account.devices.loading"),
                        Some(MODAL_ID),
                    )
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(t.devices_loading),
            );
        } else if let Some(err) = error {
            let weak = self.shell.downgrade();
            let retry_scope = scope.clone();
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .snapshot(
                        ui::snap_id!("desktop.settings.account.devices.error"),
                        Some(MODAL_ID),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_size(px(13.0))
                            .text_color(palette.danger)
                            .child(t.devices_failed.replace("{reason}", err)),
                    )
                    .child(retry_button(
                        "desktop.settings.account.devices.retry",
                        retry_label,
                        palette,
                        stops,
                        window,
                        app,
                        move |app| {
                            let s = retry_scope.clone();
                            let _ = weak.update(app, |view, cx| view.fetch_account_sessions(s, cx));
                        },
                    )),
            );
        } else if sessions.is_empty() {
            rows.push(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(t.no_devices),
            );
        }

        let prompt = RevokeSessionPrompt::keyed(window, app);
        // The row of this device signs the account out, as the account action does.
        let sign_out_busy = self.shell.read(app).cloud_action_busy();
        for (idx, session) in sessions.iter().enumerate() {
            let is_current = current_session_id == Some(session.id.as_str());
            rows.push(self.device_row(
                t,
                idx,
                session,
                is_current,
                revoking.is_some() || (is_current && sign_out_busy),
                scope,
                &prompt,
                stops,
                window,
                app,
            ));
        }

        section(Some(t.devices), rows, palette).pb(px(4.0))
    }

    #[allow(clippy::too_many_arguments)]
    fn device_row(
        &self,
        t: &'static RowStrings,
        idx: usize,
        session: &SessionInfo,
        is_current: bool,
        busy: bool,
        scope: &AccountScope,
        prompt: &Entity<RevokeSessionPrompt>,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let device_name = session
            .device_name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(t.unknown_device)
            .to_owned();
        let expiry = format_session_expiry(t, session.expires_at_ms);

        let btn_id: SharedString = format!("desktop.settings.account.device_sign_out.{idx}").into();
        let stop = focus_stop_named(ui::ElementId::Name(btn_id.clone()), stops, window, app);
        let focused = stop.handle.is_focused(window);
        let keyboard = window.last_input_was_keyboard();
        let make_target = || RevokeSessionTarget {
            scope: scope.clone(),
            session_id: session.id.clone(),
            device_label: device_name.clone(),
            is_current,
        };
        let prompt_click = prompt.clone();
        let target_click = make_target();
        let opener_click = stop.handle.clone();
        let prompt_key = prompt.clone();
        let target_key = make_target();
        let down_focus = stop.handle.clone();
        let key_stop = stop.clone();

        let mut header_line = div().flex().items_center().gap(px(8.0)).min_w_0().child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(14.0))
                .truncate()
                .child(device_name.clone()),
        );
        if is_current {
            header_line = header_line.child(
                div()
                    .flex_shrink(0.0)
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(palette.accent_soft)
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .child(t.current),
            );
        }

        let mut button = action_button(btn_id, t.sign_out, palette, false, busy)
            .track_focus(&stop.handle)
            .snapshot_focused(focused)
            .relative()
            .on_mouse_down(MouseButton::Left, move |_, window, app| {
                window.focus(&down_focus, app);
            })
            .on_click(move |_, window, app| {
                if !busy {
                    RevokeSessionPrompt::open(
                        &prompt_click,
                        RevokeSessionTarget {
                            scope: target_click.scope.clone(),
                            session_id: target_click.session_id.clone(),
                            device_label: target_click.device_label.clone(),
                            is_current: target_click.is_current,
                        },
                        opener_click.clone(),
                        window,
                        app,
                    );
                }
            })
            .on_key_down(move |event, window, app| {
                if !busy
                    && matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && !event.keystroke.modifiers.modified()
                {
                    key_stop.reveal(window);
                    RevokeSessionPrompt::open(
                        &prompt_key,
                        RevokeSessionTarget {
                            scope: target_key.scope.clone(),
                            session_id: target_key.session_id.clone(),
                            device_label: target_key.device_label.clone(),
                            is_current: target_key.is_current,
                        },
                        key_stop.handle.clone(),
                        window,
                        app,
                    );
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
            .child(stop.probe());
        if focused && keyboard {
            button = button.border_color(palette.accent);
        }

        let row = div()
            .id(("account-session-row", idx))
            .snapshot(
                ui::snap_id!("desktop.settings.account.device.{idx}"),
                Some(MODAL_ID),
            )
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .py(px(4.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .min_w_0()
                    .flex_1()
                    .child(header_line)
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(20.0))
                            .text_color(palette.text_secondary)
                            .whitespace_nowrap()
                            .truncate()
                            .child(expiry),
                    ),
            )
            .child(button);
        div().child(row)
    }
}

pub(super) fn render_revoke_session_overlay(
    prompt: &Entity<RevokeSessionPrompt>,
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    mode: ThemeMode,
    window: &mut Window,
    app: &mut App,
) -> Option<ui::AnyElement> {
    let initial = {
        let state = prompt.read(app);
        state.target.as_ref()?;
        state
            .needs_focus
            .take()
            .then(|| state.buttons.initial(true).clone())
    };
    if let Some(handle) = initial {
        window.focus(&handle, app);
    }
    let state = prompt.read(app);
    let target = state.target.as_ref()?;
    let scope = target.scope.clone();
    let session_id = target.session_id.clone();
    let device_label = target.device_label.clone();
    let is_current = target.is_current;
    let shell_read = shell.read(app);
    let lang = shell_read.state().display_language.as_str();

    let dismiss: ConfirmAction = {
        let prompt = prompt.clone();
        Rc::new(move |window, app| RevokeSessionPrompt::close(&prompt, window, app))
    };
    let accept: ConfirmAction = {
        let (prompt, shell) = (prompt.clone(), shell.clone());
        let (scope, session_id) = (scope.clone(), session_id.clone());
        Rc::new(move |window, app| {
            RevokeSessionPrompt::close(&prompt, window, app);
            shell.update(app, |view, cx| {
                view.revoke_account_session(scope.clone(), session_id.clone(), cx);
            });
        })
    };
    let keys = {
        let (prompt, shell) = (prompt.clone(), shell.clone());
        move |event: &KeyDownEvent, window: &mut Window, app: &mut App| {
            let buttons = prompt.read(app).buttons.clone();
            match confirm_key(&buttons, true, event, window, app) {
                Some(ConfirmKey::Dismiss) => {
                    RevokeSessionPrompt::close(&prompt, window, app);
                    window.prevent_default();
                    app.stop_propagation();
                }
                Some(ConfirmKey::Confirm) => {
                    RevokeSessionPrompt::close(&prompt, window, app);
                    shell.update(app, |view, cx| {
                        view.revoke_account_session(scope.clone(), session_id.clone(), cx);
                    });
                    window.prevent_default();
                    app.stop_propagation();
                }
                None if event.keystroke.key == "tab" => {
                    window.prevent_default();
                    app.stop_propagation();
                }
                None => {}
            }
        }
    };

    let viewport = window.viewport_size();
    let t = super::i18n::strings_for(lang).rows;
    let description = if is_current {
        t.sign_out_this_device.replace("{device}", &device_label)
    } else {
        t.sign_out_other_device.replace("{device}", &device_label)
    };
    let card = ConfirmModal {
        ids: ConfirmIds {
            dialog: "desktop.settings.account.revoke_confirm",
            close: "desktop.settings.account.revoke_confirm.close",
            cancel: "desktop.settings.account.revoke_confirm.cancel",
            confirm: "desktop.settings.account.revoke_confirm.confirm",
            close_icon: ui::snap_id!("desktop.settings.account.revoke_confirm.close.icon"),
            title: ui::snap_id!("desktop.settings.account.revoke_confirm.title"),
            body: ui::snap_id!("desktop.settings.account.revoke_confirm.body"),
            description: ui::snap_id!("desktop.settings.account.revoke_confirm.description"),
        },
        title: t.sign_out_title.into(),
        description: description.into(),
        confirm_label: t.sign_out,
        language: lang,
        writable: true,
        focus: &state.buttons,
        scroll: &state.scroll,
        entity: shell.entity_id(),
        viewport: (viewport.width.into(), viewport.height.into()),
        theme: mode,
        palette,
        dismiss: dismiss.clone(),
        confirm: accept,
    }
    .render(Some(window));
    let layer = div()
        .id("desktop.settings.account.revoke_confirm.layer")
        .track_focus(&state.focus)
        .capture_key_down(keys);
    Some(float_confirm(
        layer,
        "desktop.settings.account.revoke_confirm.backdrop",
        card,
        (palette, viewport),
        &dismiss,
    ))
}
