//! Account storage quota bar and signed-in session / device management panel.

use std::{cell::Cell, rc::Rc};

use affine_client::{
    auth::AccountAccess,
    remote::{Quota, SessionInfo},
};
use affine_i18n::Key;
use affine_store::AccountScope;
use blocksuite_editor::block_flow::civil_from_days;
use ui::{
    App, Div, Entity, FocusHandle, FontWeight, InteractiveElement, KeyDownEvent, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, description_text, focus_stop_named, section},
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    cloud::AccountSecurityState,
    cloud::view::action_button,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, OverlayScroll,
        confirm_key, float_confirm,
    },
    views_extra::LocalZone,
    workbench::DesktopShellView,
};

#[derive(Clone)]
pub(super) enum RevokeKind {
    Single {
        session_id: String,
        device_label: String,
        is_current: bool,
    },
    All,
}

#[derive(Clone)]
pub(super) struct RevokeTarget {
    pub(super) scope: AccountScope,
    pub(super) session_epoch: Option<u64>,
    pub(super) kind: RevokeKind,
}

pub(super) struct RevokeSessionPrompt {
    pub(super) target: Option<RevokeTarget>,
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
        target: RevokeTarget,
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
        if let Some(handle) = prompt.update(app, |state, cx| {
            state.target = None;
            state.needs_focus.set(false);
            cx.notify();
            state.opener.take()
        }) {
            window.focus(&handle, app);
        }
    }
}

pub(super) fn format_quota_bytes(bytes: u64) -> String {
    let val = bytes as f64;
    if val >= 1_073_741_824.0 {
        format!("{:.2} GB", val / 1_073_741_824.0)
    } else if val >= 1_048_576.0 {
        format!("{:.1} MB", val / 1_048_576.0)
    } else if val >= 1024.0 {
        format!("{:.1} KB", val / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn format_platform_name(platform: &str) -> &str {
    match platform.trim().to_ascii_lowercase().as_str() {
        "ios" => "iOS",
        "android" => "Android",
        "web" => "Web",
        "electron" | "desktop" => "Desktop",
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        _ => platform.trim(),
    }
}

fn format_local_datetime(ms: i64, offset_minutes: i32) -> String {
    let local_ms = ms.saturating_add(i64::from(offset_minutes).saturating_mul(60_000));
    let rem_ms = local_ms.rem_euclid(86_400_000);
    let (year, month, dom) = civil_from_days(local_ms.div_euclid(86_400_000));
    format!(
        "{year:04}-{month:02}-{dom:02} {:02}:{:02}",
        rem_ms / 3_600_000,
        (rem_ms % 3_600_000) / 60_000
    )
}

fn trimmed_non_empty(s: Option<&str>) -> Option<&str> {
    s.map(str::trim).filter(|s| !s.is_empty())
}

fn device_display_name(locale: Locale, session: &SessionInfo) -> String {
    trimmed_non_empty(session.device_name.as_deref())
        .or_else(|| trimmed_non_empty(session.platform.as_deref()).map(format_platform_name))
        .unwrap_or(Key::SettingsRowUnknownDevice.t(locale))
        .to_owned()
}

fn device_meta_parts(locale: Locale, session: &SessionInfo, zone: &LocalZone) -> Vec<String> {
    let mut parts = Vec::new();
    let has_device_name = trimmed_non_empty(session.device_name.as_deref()).is_some();
    if has_device_name && let Some(p) = trimmed_non_empty(session.platform.as_deref()) {
        parts.push(format_platform_name(p).to_owned());
    }
    if let Some(v) = trimmed_non_empty(session.app_version.as_deref()) {
        parts.push(v.to_owned());
    }
    if let Some(ms) = session.last_seen_at_ms {
        let time = format_local_datetime(ms, zone.offset_minutes(ms));
        parts.push(affine_i18n::settings_row_last_used(locale, &time));
    }
    if parts.is_empty() {
        parts.push(session.expires_at_ms.map_or_else(
            || Key::SettingsRowActiveSession.t(locale).to_owned(),
            |ms| affine_i18n::settings_row_expires(locale, &format_local_datetime(ms, 0)),
        ));
    }
    parts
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
    focused_action_button(
        retry_id.into(),
        label,
        palette,
        false,
        false,
        stops,
        window,
        app,
        move |_, _, app| action(app),
    )
}

#[allow(clippy::too_many_arguments)]
fn focused_action_button(
    btn_id: SharedString,
    label: &'static str,
    palette: DesktopPalette,
    danger: bool,
    busy: bool,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    on_activate: impl Fn(FocusHandle, &mut Window, &mut App) + 'static,
) -> ui::Stateful<ui::Div> {
    let stop = focus_stop_named(ui::ElementId::Name(btn_id.clone()), stops, window, app);
    let focused = stop.handle.is_focused(window);
    let keyboard = window.last_input_was_keyboard();
    let down_focus = stop.handle.clone();
    let on_activate = Rc::new(on_activate);
    let click_act = Rc::clone(&on_activate);
    let opener_click = stop.handle.clone();
    let key_stop = stop.clone();
    let mut button = action_button(btn_id, label, palette, false, busy)
        .track_focus(&stop.handle)
        .snapshot_focused(focused)
        .relative()
        .on_mouse_down(MouseButton::Left, move |_, window, app| {
            window.focus(&down_focus, app);
        })
        .on_click(move |_, window, app| {
            if !busy {
                click_act(opener_click.clone(), window, app);
            }
        })
        .on_key_down(move |event, window, app| {
            if !busy
                && matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !event.keystroke.modifiers.modified()
            {
                key_stop.reveal(window);
                on_activate(key_stop.handle.clone(), window, app);
                window.prevent_default();
                app.stop_propagation();
            }
        })
        .child(stop.probe());
    if danger {
        button = button
            .text_color(palette.danger)
            .border_color(palette.danger);
    }
    if focused && keyboard {
        button = button.border_color(palette.accent);
    }
    button
}

fn muted_line(text: &'static str, palette: DesktopPalette) -> Div {
    div()
        .text_size(px(13.0))
        .text_color(palette.text_secondary)
        .child(text)
}

#[allow(clippy::too_many_arguments)]
fn error_retry_row(
    error_snap: ui::SnapshotId,
    retry_id: &'static str,
    message: String,
    retry_label: &'static str,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    action: impl Fn(&mut App) + 'static,
) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .snapshot(error_snap, Some(ui::snap_id!("{MODAL_ID}")))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .text_size(px(13.0))
                .text_color(palette.danger)
                .child(message),
        )
        .child(retry_button(
            retry_id,
            retry_label,
            palette,
            stops,
            window,
            app,
            action,
        ))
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
        let locale = self.shell.read(app).state().locale();
        let retry_label = Key::SettingsCloudRetry.t(locale);
        let loading = sec.is_some_and(|s| s.quota_loading);
        let error = sec.and_then(|s| s.quota_error.as_deref());
        let quota = sec.and_then(|s| s.quota.as_ref());

        let content = if loading && quota.is_none() {
            muted_line(Key::SettingsRowQuotaLoading.t(locale), palette).snapshot(
                ui::snap_id!("desktop.settings.account.quota.loading"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
        } else if let Some(err) = error.filter(|_| quota.is_none()) {
            let (weak, retry_scope) = (self.shell.downgrade(), scope.clone());
            error_retry_row(
                ui::snap_id!("desktop.settings.account.quota.error"),
                "desktop.settings.account.quota.retry",
                affine_i18n::settings_row_quota_failed(locale, &err),
                retry_label,
                palette,
                stops,
                window,
                app,
                move |app| {
                    let s = retry_scope.clone();
                    let _ = weak.update(app, |view, cx| view.fetch_account_quota(s, cx));
                },
            )
        } else if let Some(Quota {
            storage_used_bytes,
            storage_limit_bytes,
        }) = quota
        {
            let used_label = format_quota_bytes(*storage_used_bytes);
            let (summary, ratio) = match storage_limit_bytes {
                Some(limit) if *limit > 0 => (
                    format!("{used_label} / {}", format_quota_bytes(*limit)),
                    ((*storage_used_bytes as f64) / (*limit as f64)).clamp(0.0, 1.0) as f32,
                ),
                _ => (affine_i18n::settings_row_used(locale, &used_label), 0.0_f32),
            };
            let bar_fill = if ratio >= 0.9 {
                palette.danger
            } else {
                palette.accent
            };
            div()
                .snapshot(
                    ui::snap_id!("desktop.settings.account.quota"),
                    Some(ui::snap_id!("{MODAL_ID}")),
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
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(Key::SettingsRowCloudStorage.t(locale)),
                        )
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
            muted_line(Key::SettingsRowQuotaUnavailable.t(locale), palette)
        };
        section(Some(Key::SettingsRowStorage.t(locale)), [content], palette)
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
        let locale = self.shell.read(app).state().locale();
        let retry_label = Key::SettingsCloudRetry.t(locale);
        let loading = sec.is_some_and(|s| s.sessions_loading);
        let error = sec.and_then(|s| s.sessions_error.as_deref());
        let sessions = sec.map(|s| s.sessions.as_slice()).unwrap_or(&[]);
        let loaded = sec.is_some_and(|s| s.sessions_loaded);
        let revoking = sec.is_some_and(|s| s.revoking_session_id.is_some() || s.revoking_all);

        let mut rows: Vec<Div> = Vec::new();
        if loading && !loaded {
            rows.push(
                muted_line(Key::SettingsRowDevicesLoading.t(locale), palette).snapshot(
                    ui::snap_id!("desktop.settings.account.devices.loading"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                ),
            );
        } else if let Some(err) = error
            && (!loaded || sessions.is_empty())
        {
            let (weak, retry_scope) = (self.shell.downgrade(), scope.clone());
            rows.push(error_retry_row(
                ui::snap_id!("desktop.settings.account.devices.error"),
                "desktop.settings.account.devices.retry",
                affine_i18n::settings_row_devices_failed(locale, &err),
                retry_label,
                palette,
                stops,
                window,
                app,
                move |app| {
                    let s = retry_scope.clone();
                    let _ = weak.update(app, |view, cx| view.fetch_account_sessions(s, cx));
                },
            ));
        } else if sessions.is_empty() {
            rows.push(muted_line(Key::SettingsRowNoDevices.t(locale), palette));
        } else if let Some(err) = error {
            rows.push(
                div()
                    .snapshot(
                        ui::snap_id!("desktop.settings.account.devices.error"),
                        Some(ui::snap_id!("{MODAL_ID}")),
                    )
                    .snapshot_text(err.to_owned())
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(palette.danger)
                    .child(err.to_owned()),
            );
        }

        let prompt = RevokeSessionPrompt::keyed(window, app);
        let (sign_out_busy, session_epoch) = {
            let view = self.shell.read(app);
            (
                view.cloud_action_busy(),
                view.cloud.session_epochs.get(scope).copied(),
            )
        };
        let zone = LocalZone::system();
        for (idx, session) in sessions.iter().enumerate() {
            let is_current = session.current
                || current_session_id.is_some_and(|id| !id.is_empty() && id == session.id.as_str());
            rows.push(self.device_row(
                locale,
                idx,
                session,
                is_current,
                revoking || (is_current && sign_out_busy),
                scope,
                session_epoch,
                &zone,
                &prompt,
                stops,
                window,
                app,
            ));
        }
        if sessions.len() > 1 {
            let prompt_all = prompt.clone();
            let target = RevokeTarget {
                scope: scope.clone(),
                session_epoch,
                kind: RevokeKind::All,
            };
            let btn = focused_action_button(
                "desktop.settings.account.devices.sign_out_all".into(),
                Key::SettingsRowSignOutAll.t(locale),
                palette,
                true,
                revoking || sign_out_busy,
                stops,
                window,
                app,
                move |opener, window, app| {
                    RevokeSessionPrompt::open(&prompt_all, target.clone(), opener, window, app);
                },
            );
            rows.push(div().flex().pt(px(4.0)).child(div().flex_1()).child(btn));
        }

        let description = Key::SettingsRowDevicesDesc.t(locale);
        div()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(palette.border)
            .pb(px(24.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .mb(px(16.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .line_height(px(22.0))
                            .text_color(palette.text_secondary)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(Key::SettingsRowDevices.t(locale)),
                    )
                    .child(
                        description_text(description, palette)
                            .snapshot(
                                ui::snap_id!("desktop.settings.account.devices.description"),
                                Some(ui::snap_id!("{MODAL_ID}")),
                            )
                            .snapshot_text(description),
                    ),
            )
            .child(div().flex().flex_col().gap(px(24.0)).children(rows))
    }

    #[allow(clippy::too_many_arguments)]
    fn device_row(
        &self,
        locale: Locale,
        idx: usize,
        session: &SessionInfo,
        is_current: bool,
        busy: bool,
        scope: &AccountScope,
        session_epoch: Option<u64>,
        zone: &LocalZone,
        prompt: &Entity<RevokeSessionPrompt>,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let device_name = device_display_name(locale, session);
        let meta = device_meta_parts(locale, session, zone).join(" · ");
        let target = RevokeTarget {
            scope: scope.clone(),
            session_epoch,
            kind: RevokeKind::Single {
                session_id: session.id.clone(),
                device_label: device_name.clone(),
                is_current,
            },
        };
        let prompt_row = prompt.clone();
        let button = focused_action_button(
            format!("desktop.settings.account.device_sign_out.{idx}").into(),
            Key::SettingsRowSignOut.t(locale),
            palette,
            false,
            busy,
            stops,
            window,
            app,
            move |opener, window, app| {
                RevokeSessionPrompt::open(&prompt_row, target.clone(), opener, window, app);
            },
        );

        let mut header_line = div().flex().items_center().gap(px(8.0)).min_w_0().child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(14.0))
                .truncate()
                .child(device_name),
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
                    .child(Key::SettingsRowCurrent.t(locale)),
            );
        }

        let row = div()
            .id(("account-session-row", idx))
            .snapshot(
                ui::snap_id!("desktop.settings.account.device.{idx}"),
                Some(ui::snap_id!("{MODAL_ID}")),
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
                            .child(meta),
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
    let target = state.target.clone()?;
    let lang = shell.read(app).state().display_language.as_str();

    let dismiss: ConfirmAction = {
        let prompt = prompt.clone();
        Rc::new(move |window, app| RevokeSessionPrompt::close(&prompt, window, app))
    };
    let accept: ConfirmAction = {
        let (prompt, shell, target) = (prompt.clone(), shell.clone(), target.clone());
        Rc::new(move |window, app| {
            RevokeSessionPrompt::close(&prompt, window, app);
            let target = target.clone();
            shell.update(app, |view, cx| match target.kind {
                RevokeKind::Single {
                    session_id,
                    is_current,
                    ..
                } => view.revoke_account_session_for_epoch(
                    target.scope,
                    session_id,
                    target.session_epoch,
                    is_current,
                    cx,
                ),
                RevokeKind::All => {
                    view.request_revoke_all_sessions(target.scope, target.session_epoch, cx);
                }
            });
        })
    };
    let keys = {
        let (prompt, dismiss, accept) = (prompt.clone(), dismiss.clone(), accept.clone());
        move |event: &KeyDownEvent, window: &mut Window, app: &mut App| {
            let buttons = prompt.read(app).buttons.clone();
            match confirm_key(&buttons, true, event, window, app) {
                Some(ConfirmKey::Dismiss) => dismiss(window, app),
                Some(ConfirmKey::Confirm) => accept(window, app),
                None if event.keystroke.key == "tab" => {}
                None => return,
            }
            window.prevent_default();
            app.stop_propagation();
        }
    };

    let viewport = window.viewport_size();
    let locale = Locale::parse(lang);
    let (title, description, confirm_label) = match &target.kind {
        RevokeKind::Single {
            device_label,
            is_current,
            ..
        } => (
            Key::SettingsRowSignOutTitle.t(locale),
            if *is_current {
                affine_i18n::settings_row_sign_out_this_device(locale, &device_label)
            } else {
                affine_i18n::settings_row_sign_out_other_device(locale, &device_label)
            },
            Key::SettingsRowSignOut.t(locale),
        ),
        RevokeKind::All => (
            Key::SettingsRowSignOutAllTitle.t(locale),
            Key::SettingsRowSignOutAllConfirm.t(locale).to_owned(),
            Key::SettingsRowSignOutAll.t(locale),
        ),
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
        title: title.into(),
        description: description.into(),
        confirm_label: confirm_label.into(),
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
        (&dismiss, false),
    ))
}
