//! The `License` page of a self-hosted workspace that the account owns. It shows the installed
//! license or that none is active. With the license port of the server it also changes the
//! license, as the web `0.27.5` page does: a license key or a license file activates a
//! workspace without a license, a new file replaces a one-time license, and a confirmation
//! deactivates the license.

use std::{cell::Cell, rc::Rc};

use affine_client::remote::{
    LicenseActivationMode, LicenseScopeKind, LicenseVariant, WorkspaceLicense,
};
use affine_i18n::Key;
use ui::{
    App, Div, Entity, FocusHandle, FontWeight, InteractiveElement, KeyDownEvent, ParentElement,
    Styled, Window, div, px,
};
use ui_i18n::Locale;

use super::{
    MODAL_ID, SettingsModal,
    billing_format::{Tone, format_day, interval_name, license_variant, plan_name},
    billing_page::{BillingView, card, loading, open_external, page_button, secondary_line, tag},
    controls::{FocusStops, push_focus_stop, section},
    notifications_page::error_line,
    text_input::keyed_input,
};
use crate::{
    DesktopFlexExt as _, DesktopPalette,
    cloud::{BillingEntry, BillingKey, BillingTarget, LicenseOp, LicenseOutcome, PRO_CONTACT_URL},
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, ConfirmSnapshots,
        OverlayScroll, confirm_key, float_confirm,
    },
    workbench::DesktopShellView,
};

const RUNTIME_PREFIX: &str = "settings-license";
const SNAPSHOT_PREFIX: &str = "desktop.settings.license";
const KEY_INPUT: &str = "settings-license-key";
const KEY_PLACEHOLDER: &str = "AAAA-AAAA-AAAA-AAAA-AAAA";
const CONFIRM: &str = "settings-license-deactivate-confirm";
/// One `name: value` line of the license card.
fn fact(label: &'static str, value: String, palette: DesktopPalette) -> Div {
    div()
        .flex()
        .justify_between()
        .gap(px(12.0))
        .text_size(px(13.0))
        .line_height(px(22.0))
        .child(div().text_color(palette.text_secondary).child(label))
        .child(div().min_w_0().truncate().child(value))
}

fn activation_mode_label(mode: &LicenseActivationMode, read_only: bool, locale: Locale) -> &str {
    match mode {
        LicenseActivationMode::Embedded => Key::CloudBillingLicenseModeEmbedded.t(locale),
        LicenseActivationMode::Offline if read_only => {
            Key::CloudBillingLicenseModeOfflineFile.t(locale)
        }
        LicenseActivationMode::Offline => Key::CloudBillingLicenseModeOffline.t(locale),
        LicenseActivationMode::Online => Key::CloudBillingLicenseModeOnline.t(locale),
        LicenseActivationMode::Other(other) => other.as_str(),
    }
}

fn scope_label(scope: &LicenseScopeKind, locale: Locale) -> &str {
    match scope {
        LicenseScopeKind::Instance => Key::CloudBillingLicenseScopeInstance.t(locale),
        LicenseScopeKind::Workspace => Key::CloudBillingLicenseScopeWorkspace.t(locale),
        LicenseScopeKind::Other(other) => other.as_str(),
    }
}

fn license_card(license: &WorkspaceLicense, locale: Locale, palette: DesktopPalette) -> Div {
    let expires = license.expired_at_ms.map_or_else(
        || Key::CloudBillingNeverExpires.t(locale).to_owned(),
        format_day,
    );
    let seats = affine_i18n::cloud_billing_seats_value(locale, u64::from(license.quantity));
    let mode_text = license
        .activation_mode
        .as_ref()
        .map(|mode| activation_mode_label(mode, license.read_only, locale));
    let scope_text = license
        .scope
        .as_ref()
        .map(|scope| scope_label(scope, locale));
    let mut snap_parts = vec![seats.clone(), expires.clone()];
    if let Some(mode) = mode_text {
        snap_parts.push(mode.to_owned());
    }
    if let Some(scope) = scope_text {
        snap_parts.push(scope.to_owned());
    }
    if license.read_only {
        snap_parts.push(Key::CloudBillingLicenseReadOnly.t(locale).to_owned());
    }
    if let Some(org) = &license.organization {
        snap_parts.push(org.clone());
    }
    let mut header = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .pb(px(4.0))
        .child(
            div()
                .text_size(px(16.0))
                .line_height(px(24.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(plan_name(
                    affine_client::remote::CloudPlan::SelfHostedTeam,
                    locale,
                )),
        )
        .child(tag(
            license_variant(license.variant.as_ref(), locale),
            Tone::Neutral,
            palette,
        ));
    if license.read_only {
        header = header.child(tag(
            Key::CloudBillingLicenseReadOnly.t(locale),
            Tone::Neutral,
            palette,
        ));
    }
    let mut el = card(ui::snap_id!("{SNAPSHOT_PREFIX}.card"), palette)
        .snapshot_text(snap_parts.join(" · "))
        .child(header)
        .child(fact(Key::CloudBillingSeats.t(locale), seats, palette))
        .child(fact(
            Key::CloudBillingBillingPeriod.t(locale),
            interval_name(&license.interval, locale).to_owned(),
            palette,
        ));
    if let Some(mode) = mode_text {
        el = el.child(fact(
            Key::CloudBillingLicenseMode.t(locale),
            mode.to_owned(),
            palette,
        ));
    }
    if let Some(scope) = scope_text {
        el = el.child(fact(
            Key::CloudBillingLicenseScope.t(locale),
            scope.to_owned(),
            palette,
        ));
    }
    if let Some(org) = &license.organization {
        el = el.child(fact(
            Key::CloudBillingLicenseOrganization.t(locale),
            org.clone(),
            palette,
        ));
    }
    el.child(fact(
        Key::CloudBillingInstalled.t(locale),
        format_day(license.installed_at_ms),
        palette,
    ))
    .child(fact(
        Key::CloudBillingValidated.t(locale),
        format_day(license.validated_at_ms),
        palette,
    ))
    .child(fact(Key::CloudBillingExpires.t(locale), expires, palette))
}

/// A row with a title, a description, and its controls below them.
fn write_row(
    snap: ui::SnapshotId,
    title: &'static str,
    description: &'static str,
    controls: Div,
    palette: DesktopPalette,
) -> Div {
    let description = secondary_line(description, palette);
    div()
        .snapshot(snap, Some(ui::snap_id!("{MODAL_ID}")))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .pt(px(8.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(description),
        )
        .child(controls)
}

fn outcome_text(outcome: LicenseOutcome, locale: Locale) -> &'static str {
    match outcome {
        LicenseOutcome::Activated => Key::CloudBillingLicenseActivated.t(locale),
        LicenseOutcome::Installed => Key::CloudBillingLicenseInstalled.t(locale),
        LicenseOutcome::Deactivated => Key::CloudBillingLicenseDeactivated.t(locale),
        LicenseOutcome::EmptyKey => Key::CloudBillingLicenseEmptyKey.t(locale),
        LicenseOutcome::EmptyFile => Key::CloudBillingLicenseEmptyFile.t(locale),
        LicenseOutcome::FileTooLarge => Key::CloudBillingLicenseFileTooLarge.t(locale),
        LicenseOutcome::UnreadableFile => Key::CloudBillingLicenseUnreadable.t(locale),
        LicenseOutcome::AlreadyActive => Key::CloudBillingLicenseAlreadyActive.t(locale),
        LicenseOutcome::Expired => Key::CloudBillingLicenseExpired.t(locale),
        LicenseOutcome::Invalid => Key::CloudBillingLicenseInvalid.t(locale),
        LicenseOutcome::NotFound => Key::CloudBillingLicenseNotFound.t(locale),
        LicenseOutcome::PermissionDenied => Key::CloudBillingLicensePermission.t(locale),
        LicenseOutcome::Network => Key::CloudBillingLicenseNetwork.t(locale),
        LicenseOutcome::Failed => Key::CloudBillingLicenseFailed.t(locale),
    }
}

/// The focus of the open deactivation confirmation, kept between frames.
#[derive(Clone)]
struct ConfirmUi {
    layer: FocusHandle,
    buttons: ConfirmFocus,
    scroll: Rc<OverlayScroll>,
    /// The view token that the focus was last placed for.
    placed: Rc<Cell<u64>>,
    /// The confirmation button that had the focus last: 0 for close, 2 for confirm.
    last: Rc<Cell<usize>>,
}

impl ConfirmUi {
    fn keyed(window: &mut Window, app: &mut App) -> Entity<Self> {
        window.use_keyed_state(CONFIRM, app, |_, cx| Self {
            layer: cx.focus_handle(),
            buttons: ConfirmFocus::new(cx),
            scroll: Rc::default(),
            placed: Rc::default(),
            last: Rc::new(Cell::new(2)),
        })
    }

    fn stops(&self) -> [&FocusHandle; 3] {
        [
            &self.buttons.close,
            &self.buttons.cancel,
            &self.buttons.confirm,
        ]
    }

    /// Keeps the focus in the confirmation. The settings modal steps `Tab` through all of its
    /// stops, so a step past the first or the last button comes back at the other end.
    fn hold_focus(&self, view: u64, window: &mut Window, app: &mut App) {
        if self.placed.replace(view) != view {
            self.last.set(2);
            window.focus(&self.buttons.confirm, app);
            return;
        }
        match self.stops().iter().position(|h| h.is_focused(window)) {
            Some(index) => self.last.set(index),
            None => {
                let next = if self.last.get() == 0 { 2 } else { 0 };
                self.last.set(next);
                window.focus(self.stops()[next], app);
            }
        }
    }
}

impl SettingsModal {
    pub(super) fn license_sections(
        &self,
        view_token: u64,
        locale: Locale,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        let shell = self.shell.read(app);
        let Some(key) = shell.license_key() else {
            return Vec::new();
        };
        if shell.active_workspace_is_free_oss() {
            let prompt = Key::SettingsAdminProImagePrompt.t(locale);
            let contact = page_button(
                format!("{RUNTIME_PREFIX}.contact").into(),
                ui::snap_id!("{SNAPSHOT_PREFIX}.contact"),
                Key::SettingsAboutContactTitle.t(locale),
                None,
                false,
                palette,
                stops,
                window,
                app,
                |app| open_external(PRO_CONTACT_URL, app),
            );
            let notice = card(ui::snap_id!("{SNAPSHOT_PREFIX}.oss_notice"), palette)
                .snapshot_text(prompt)
                .child(div().font_weight(FontWeight::SEMIBOLD).child(prompt))
                .child(div().pt(px(8.0)).flex().child(contact));
            return vec![section(
                Some(Key::CloudBillingLicenseSection.t(locale)),
                [notice],
                palette,
            )];
        }
        let entry = &shell.cloud.billing.license;
        let stale = BillingEntry::needs_read(entry, &key, view_token, shell.cloud_now_ms());
        let view = BillingView::of(BillingEntry::of(entry, &key));
        if stale {
            self.shell.update(app, |shell, cx| {
                shell.fetch_billing(BillingTarget::License, 0, view_token, cx)
            });
        }
        let Some(view) = view else {
            return vec![section(
                Some(Key::CloudBillingLicenseSection.t(locale)),
                [loading(
                    ui::snap_id!("{SNAPSHOT_PREFIX}.loading"),
                    locale,
                    palette,
                )],
                palette,
            )];
        };
        let mut rows = Vec::new();
        if let Some(error) = &view.error {
            rows.push(self.error_row(
                (RUNTIME_PREFIX, SNAPSHOT_PREFIX),
                (BillingTarget::License, view_token),
                &view,
                error,
                locale,
                stops,
                window,
                app,
            ));
        }
        match &view.data {
            Some((_, Some(license))) => rows.push(license_card(license, locale, palette)),
            Some((_, None)) => rows.push(
                div()
                    .snapshot(
                        ui::snap_id!("{SNAPSHOT_PREFIX}.none"),
                        Some(ui::snap_id!("{MODAL_ID}")),
                    )
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(Key::CloudBillingNoLicense.t(locale)),
                    )
                    .child(secondary_line(
                        Key::CloudBillingNoLicenseDesc.t(locale),
                        palette,
                    )),
            ),
            None if view.error.is_none() => rows.push(loading(
                ui::snap_id!("{SNAPSHOT_PREFIX}.loading"),
                locale,
                palette,
            )),
            None => {}
        }
        let write_key = self.shell.read(app).license_write_key();
        if let (Some((_, license)), Some(key)) = (&view.data, write_key) {
            self.shell.update(app, |shell, _| {
                (shell.cloud.billing.license_write).visit(&key, view_token)
            });
            rows.extend(self.license_changes(
                &key,
                license.as_ref(),
                view_token,
                locale,
                stops,
                window,
                app,
            ));
        }
        vec![section(
            Some(Key::CloudBillingLicenseSection.t(locale)),
            rows,
            palette,
        )]
    }

    /// The controls that change the license, their outcome, and the open confirmation.
    #[allow(clippy::too_many_arguments)]
    fn license_changes(
        &self,
        key: &BillingKey,
        license: Option<&WorkspaceLicense>,
        view_token: u64,
        locale: Locale,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        let shell = self.shell.read(app);
        let state = &shell.cloud.billing.license_write;
        let busy = state.busy(key);
        let ready = shell.license_write_ready(key);
        let outcome = state.outcome(key);
        let confirm_open = state.confirm_open(key);
        let draft = state.draft();
        if !confirm_open {
            // A closed confirmation gives the focus back to the settings modal.
            let confirm = ConfirmUi::keyed(window, app);
            if confirm.read(app).placed.replace(0) != 0 {
                window.focus(&self.focus, app);
            }
        }
        let weak = self.shell.downgrade();
        let upload = |id: String,
                      snapshot: ui::SnapshotId,
                      stops: &mut FocusStops,
                      window: &mut Window,
                      app: &mut App| {
            let shell = weak.clone();
            let key = key.clone();
            page_button(
                id.into(),
                snapshot,
                Key::CloudBillingLicenseUpload.t(locale),
                None,
                !ready,
                palette,
                stops,
                window,
                app,
                move |app| pick_license_file(shell.clone(), key.clone(), app),
            )
        };
        let mut rows = Vec::new();
        match license {
            None => {
                let input = keyed_input(
                    (KEY_INPUT, ui::hash(&(key, draft))),
                    ui::snap_id!("desktop.settings.license.key"),
                    "",
                    KEY_PLACEHOLDER,
                    busy.is_some(),
                    palette,
                    None,
                    Some({
                        let shell = weak.clone();
                        Rc::new(move |value: String, _: &mut Window, app: &mut App| {
                            let _ =
                                shell.update(app, |shell, cx| shell.activate_license(&value, cx));
                        })
                    }),
                    None,
                    stops,
                    window,
                    app,
                );
                let typed = input.downgrade();
                let activate = page_button(
                    format!("{RUNTIME_PREFIX}.activate").into(),
                    ui::snap_id!("{SNAPSHOT_PREFIX}.activate"),
                    Key::CloudBillingLicenseActivate.t(locale),
                    None,
                    !ready,
                    palette,
                    stops,
                    window,
                    app,
                    {
                        let shell = weak.clone();
                        move |app| {
                            let value = typed
                                .upgrade()
                                .map(|input| input.read(app).text().to_owned())
                                .unwrap_or_default();
                            let _ =
                                shell.update(app, |shell, cx| shell.activate_license(&value, cx));
                        }
                    },
                );
                let field = div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().flex_1().min_w_0().child(input))
                    .child(activate);
                rows.push(write_row(
                    ui::snap_id!("desktop.settings.license.activate_row"),
                    Key::CloudBillingLicenseActivateTitle.t(locale),
                    Key::CloudBillingLicenseActivateDesc.t(locale),
                    field,
                    palette,
                ));
                let button = upload(
                    format!("{RUNTIME_PREFIX}.upload"),
                    ui::snap_id!("{SNAPSHOT_PREFIX}.upload"),
                    stops,
                    window,
                    app,
                );
                rows.push(write_row(
                    ui::snap_id!("desktop.settings.license.upload_row"),
                    Key::CloudBillingLicenseUploadTitle.t(locale),
                    Key::CloudBillingLicenseUploadDesc.t(locale),
                    div().flex().child(button),
                    palette,
                ));
            }
            Some(license) if license.read_only => {
                let text = Key::CloudBillingLicenseReadOnlyDesc.t(locale);
                rows.push(
                    secondary_line(text, palette)
                        .snapshot(
                            ui::snap_id!("{SNAPSHOT_PREFIX}.read_only"),
                            Some(ui::snap_id!("{MODAL_ID}")),
                        )
                        .snapshot_text(text),
                );
            }
            Some(license) => {
                let one_time = matches!(license.variant, Some(LicenseVariant::Onetime));
                let is_offline = matches!(
                    license.activation_mode,
                    Some(LicenseActivationMode::Offline)
                );
                if one_time || is_offline {
                    let button = upload(
                        format!("{RUNTIME_PREFIX}.replace"),
                        ui::snap_id!("{SNAPSHOT_PREFIX}.replace"),
                        stops,
                        window,
                        app,
                    );
                    rows.push(write_row(
                        ui::snap_id!("desktop.settings.license.replace_row"),
                        Key::CloudBillingLicenseReplaceTitle.t(locale),
                        Key::CloudBillingLicenseReplaceDesc.t(locale),
                        div().flex().child(button),
                        palette,
                    ));
                }
                let shell = weak.clone();
                let deactivate = page_button(
                    format!("{RUNTIME_PREFIX}.deactivate").into(),
                    ui::snap_id!("{SNAPSHOT_PREFIX}.deactivate"),
                    Key::CloudBillingLicenseDeactivate.t(locale),
                    None,
                    !ready,
                    palette,
                    stops,
                    window,
                    app,
                    move |app| {
                        let _ = shell.update(app, |shell, cx| shell.open_license_deactivation(cx));
                    },
                );
                rows.push(div().flex().pt(px(8.0)).child(deactivate));
                if confirm_open {
                    let text = if one_time || is_offline {
                        Key::CloudBillingLicenseDeactivateOneTime.t(locale)
                    } else {
                        Key::CloudBillingLicenseDeactivateRecurring.t(locale)
                    };
                    let busy = busy == Some(LicenseOp::Deactivate);
                    rows.push(
                        self.deactivate_confirm(view_token, text, busy, locale, stops, window, app),
                    );
                }
            }
        }
        if let Some(outcome) = outcome {
            let text = outcome_text(outcome, locale);
            rows.push(if outcome.is_error() {
                error_line(ui::snap_id!("{SNAPSHOT_PREFIX}.outcome"), text, palette)
            } else {
                secondary_line(text, palette)
                    .snapshot(
                        ui::snap_id!("{SNAPSHOT_PREFIX}.outcome"),
                        Some(ui::snap_id!("{MODAL_ID}")),
                    )
                    .snapshot_text(text)
                    .text_color(palette.accent)
            });
        }
        rows
    }

    /// The deactivation confirmation over the window. A deactivation that runs keeps it open.
    #[allow(clippy::too_many_arguments)]
    fn deactivate_confirm(
        &self,
        view_token: u64,
        description: &'static str,
        busy: bool,
        locale: Locale,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let state = ConfirmUi::keyed(window, app).read(app).clone();
        for handle in state.stops() {
            push_focus_stop(handle.clone(), Default::default(), stops);
        }
        state.hold_focus(view_token, window, app);
        let shell = self.shell.read(app);
        let theme = shell.state().theme;
        let lang = shell.state().display_language.clone();
        let dismiss: ConfirmAction = {
            let shell = self.shell.downgrade();
            Rc::new(move |_, app| {
                let _ = shell.update(app, |shell, cx| shell.close_license_deactivation(cx));
            })
        };
        let accept: ConfirmAction = {
            let shell = self.shell.downgrade();
            Rc::new(move |_, app| {
                let _ = shell.update(app, |shell, cx| shell.deactivate_license(cx));
            })
        };
        let keys = {
            let (buttons, dismiss, accept) =
                (state.buttons.clone(), dismiss.clone(), accept.clone());
            move |event: &KeyDownEvent, window: &mut Window, app: &mut App| match confirm_key(
                &buttons, !busy, event, window, app,
            ) {
                Some(ConfirmKey::Dismiss) => dismiss(window, app),
                Some(ConfirmKey::Confirm) => accept(window, app),
                None => {}
            }
        };
        let viewport = window.viewport_size();
        let card = ConfirmModal {
            ids: ConfirmIds {
                dialog: CONFIRM,
                close: "settings-license-deactivate-close",
                cancel: "settings-license-deactivate-cancel",
                confirm: "settings-license-deactivate-ok",
                close_icon: ui::snap_id!("desktop.settings.license.deactivate_confirm.close.icon"),
                title: ui::snap_id!("desktop.settings.license.deactivate_confirm.title"),
                body: ui::snap_id!("desktop.settings.license.deactivate_confirm.body"),
                description: ui::snap_id!(
                    "desktop.settings.license.deactivate_confirm.description"
                ),
            },
            title: Key::CloudBillingLicenseDeactivateTitle.t(locale).into(),
            description: description.into(),
            confirm_label: Key::SettingsCloudConfirm.t(locale).into(),
            language: &lang,
            writable: !busy,
            focus: &state.buttons,
            scroll: &state.scroll,
            entity: self.shell.entity_id(),
            viewport: (viewport.width.into(), viewport.height.into()),
            theme,
            palette: self.palette,
            dismiss: dismiss.clone(),
            confirm: accept,
        }
        .render_primary_with_snapshots(
            Key::SettingsGeneralCancel.t(locale),
            ConfirmSnapshots {
                dialog: ui::snap_id!("desktop.settings.license.deactivate_confirm"),
                close: ui::snap_id!("desktop.settings.license.deactivate_confirm.close"),
                cancel: ui::snap_id!("desktop.settings.license.deactivate_confirm.cancel"),
                confirm: ui::snap_id!("desktop.settings.license.deactivate_confirm.confirm"),
            },
            Some(window),
        );
        let layer = div()
            .id("settings-license-deactivate-layer")
            .track_focus(&state.layer)
            .capture_key_down(keys);
        div().child(float_confirm(
            layer,
            "settings-license-deactivate-backdrop",
            card,
            (self.palette, viewport),
            (&dismiss, false),
        ))
    }
}

/// Pick one license file and install it for `expected`, the workspace key of the page now. A
/// canceled picker changes nothing, and a page of another key by the answer drops the file.
fn pick_license_file(shell: ui::WeakEntity<DesktopShellView>, expected: BillingKey, app: &mut App) {
    let picked = pick_file(app);
    app.spawn(async move |cx| {
        let picked = picked.await;
        let _ = shell.update(cx, |shell, cx| match picked {
            Ok(Some((name, bytes))) => shell.install_license(expected, name, bytes, cx),
            Ok(None) => {}
            Err(()) => shell.unreadable_license_file(expected, cx),
        });
    })
    .detach();
}

type Picked = Result<Option<(String, Vec<u8>)>, ()>;

/// The platform file picker for one file. The read stops one byte past the license limit, so
/// the page can refuse a larger file without reading all of it.
#[cfg(not(target_arch = "wasm32"))]
fn pick_file(app: &App) -> ui::Task<Picked> {
    use std::io::Read as _;

    use affine_client::remote::MAX_LICENSE_FILE_BYTES;

    let picked = app.prompt_for_paths(ui::PathPromptOptions::default());
    let executor = app.background_executor().clone();
    app.foreground_executor().spawn(async move {
        let path = match picked.await {
            Ok(Ok(Some(paths))) => paths.into_iter().next(),
            Ok(Ok(None)) | Err(_) => None,
            Ok(Err(_)) => return Err(()),
        };
        let Some(path) = path else {
            return Ok(None);
        };
        executor
            .spawn(async move {
                let name = (path.file_name())
                    .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
                let mut bytes = Vec::new();
                std::fs::File::open(&path)
                    .and_then(|file| {
                        file.take(MAX_LICENSE_FILE_BYTES as u64 + 1)
                            .read_to_end(&mut bytes)
                    })
                    .map(|_| Some((name, bytes)))
                    .map_err(|_| ())
            })
            .await
    })
}

/// The browser file picker for one file. The read stops one byte past the license limit, so
/// the page can refuse a larger file without reading all of it.
#[cfg(target_arch = "wasm32")]
fn pick_file(app: &App) -> ui::Task<Picked> {
    use affine_client::remote::MAX_LICENSE_FILE_BYTES;

    let picked = crate::import_export::pick_file_head(".lic,.license", MAX_LICENSE_FILE_BYTES + 1);
    app.foreground_executor().spawn(async move {
        let file = picked.await.map_err(|_| ())?;
        if file.is_null() || file.is_undefined() {
            return Ok(None);
        }
        let name = js_sys::Reflect::get(&file, &"name".into())
            .ok()
            .and_then(|name| name.as_string())
            .unwrap_or_default();
        let bytes = js_sys::Reflect::get(&file, &"bytes".into()).map_err(|_| ())?;
        Ok(Some((name, js_sys::Uint8Array::new(&bytes).to_vec())))
    })
}
