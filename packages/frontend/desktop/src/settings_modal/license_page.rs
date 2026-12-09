//! The `License` page of a self-hosted workspace that the account owns. It shows the installed
//! license or that none is active. With the license port of the server it also changes the
//! license, as the web `0.27.5` page does: a license key or a license file activates a
//! workspace without a license, a new file replaces a one-time license, and a confirmation
//! deactivates the license.

use std::{cell::Cell, rc::Rc};

use affine_client::remote::{LicenseVariant, WorkspaceLicense};
use ui::{
    App, Div, Entity, FocusHandle, FontWeight, InteractiveElement, KeyDownEvent, ParentElement,
    Styled, Window, div, px,
};

use super::{
    MODAL_ID, SettingsModal,
    billing_format::{Tone, format_day, interval_name, license_variant, plan_name},
    billing_page::{BillingView, card, loading, page_button, secondary_line, tag},
    controls::{FocusStops, push_focus_stop, section},
    i18n::{BillingStrings, strings_for},
    notifications_page::error_line,
    text_input::keyed_input,
};
use crate::{
    DesktopFlexExt as _, DesktopPalette,
    cloud::{BillingEntry, BillingKey, BillingTarget, LicenseOp, LicenseOutcome},
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, ConfirmSnapshots,
        OverlayScroll, confirm_key, float_confirm,
    },
    workbench::DesktopShellView,
};

const PREFIX: &str = "desktop.settings.license";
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

fn license_card(license: &WorkspaceLicense, b: &BillingStrings, palette: DesktopPalette) -> Div {
    let expires = license
        .expired_at_ms
        .map_or_else(|| b.never_expires.to_owned(), format_day);
    let seats = b.seats_value.replace("{n}", &license.quantity.to_string());
    card(format!("{PREFIX}.card").into(), palette)
        .snapshot_text(ui::snap_id!("{seats} · {expires}"))
        .child(
            div()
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
                            b,
                        )),
                )
                .child(tag(
                    license_variant(license.variant.as_ref(), b),
                    Tone::Neutral,
                    palette,
                )),
        )
        .child(fact(b.seats, seats, palette))
        .child(fact(
            b.billing_period,
            interval_name(&license.interval, b).to_owned(),
            palette,
        ))
        .child(fact(
            b.installed,
            format_day(license.installed_at_ms),
            palette,
        ))
        .child(fact(
            b.validated,
            format_day(license.validated_at_ms),
            palette,
        ))
        .child(fact(b.expires, expires, palette))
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
        .snapshot(snap, Some(MODAL_ID))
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

fn outcome_text(outcome: LicenseOutcome, b: &BillingStrings) -> &'static str {
    match outcome {
        LicenseOutcome::Activated => b.license_activated,
        LicenseOutcome::Installed => b.license_installed,
        LicenseOutcome::Deactivated => b.license_deactivated,
        LicenseOutcome::EmptyKey => b.license_empty_key,
        LicenseOutcome::EmptyFile => b.license_empty_file,
        LicenseOutcome::FileTooLarge => b.license_file_too_large,
        LicenseOutcome::UnreadableFile => b.license_unreadable,
        LicenseOutcome::AlreadyActive => b.license_already_active,
        LicenseOutcome::Expired => b.license_expired,
        LicenseOutcome::Invalid => b.license_invalid,
        LicenseOutcome::NotFound => b.license_not_found,
        LicenseOutcome::PermissionDenied => b.license_permission,
        LicenseOutcome::Network => b.license_network,
        LicenseOutcome::Failed => b.license_failed,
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
        b: &'static BillingStrings,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        let shell = self.shell.read(app);
        let Some(key) = shell.license_key() else {
            return Vec::new();
        };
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
                Some(b.license_section),
                [loading(PREFIX, b, palette)],
                palette,
            )];
        };
        let mut rows = Vec::new();
        if let Some(error) = &view.error {
            rows.push(self.error_row(
                PREFIX,
                (BillingTarget::License, view_token),
                &view,
                error,
                b,
                stops,
                window,
                app,
            ));
        }
        match &view.data {
            Some((_, Some(license))) => rows.push(license_card(license, b, palette)),
            Some((_, None)) => rows.push(
                div()
                    .snapshot(ui::snap_id!("{PREFIX}.none"), Some(MODAL_ID))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(b.no_license))
                    .child(secondary_line(b.no_license_desc, palette)),
            ),
            None if view.error.is_none() => rows.push(loading(PREFIX, b, palette)),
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
                b,
                stops,
                window,
                app,
            ));
        }
        vec![section(Some(b.license_section), rows, palette)]
    }

    /// The controls that change the license, their outcome, and the open confirmation.
    #[allow(clippy::too_many_arguments)]
    fn license_changes(
        &self,
        key: &BillingKey,
        license: Option<&WorkspaceLicense>,
        view_token: u64,
        b: &'static BillingStrings,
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
        let upload = |id: String, stops: &mut FocusStops, window: &mut Window, app: &mut App| {
            let shell = weak.clone();
            let key = key.clone();
            page_button(
                id.into(),
                b.license_upload,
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
                    format!("{PREFIX}.activate").into(),
                    b.license_activate,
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
                    b.license_activate_title,
                    b.license_activate_desc,
                    field,
                    palette,
                ));
                let button = upload(format!("{PREFIX}.upload"), stops, window, app);
                rows.push(write_row(
                    ui::snap_id!("desktop.settings.license.upload_row"),
                    b.license_upload_title,
                    b.license_upload_desc,
                    div().flex().child(button),
                    palette,
                ));
            }
            Some(license) => {
                let one_time = matches!(license.variant, Some(LicenseVariant::Onetime));
                if one_time {
                    let button = upload(format!("{PREFIX}.replace"), stops, window, app);
                    rows.push(write_row(
                        ui::snap_id!("desktop.settings.license.replace_row"),
                        b.license_replace_title,
                        b.license_replace_desc,
                        div().flex().child(button),
                        palette,
                    ));
                }
                let shell = weak.clone();
                let deactivate = page_button(
                    format!("{PREFIX}.deactivate").into(),
                    b.license_deactivate,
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
                    let text = if one_time {
                        b.license_deactivate_one_time
                    } else {
                        b.license_deactivate_recurring
                    };
                    let busy = busy == Some(LicenseOp::Deactivate);
                    rows.push(
                        self.deactivate_confirm(view_token, text, busy, b, stops, window, app),
                    );
                }
            }
        }
        if let Some(outcome) = outcome {
            let text = outcome_text(outcome, b);
            rows.push(if outcome.is_error() {
                error_line(ui::snap_id!("{PREFIX}.outcome"), text, palette)
            } else {
                secondary_line(text, palette)
                    .snapshot(ui::snap_id!("{PREFIX}.outcome"), Some(MODAL_ID))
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
        b: &'static BillingStrings,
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
        let t = strings_for(&lang);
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
            title: b.license_deactivate_title.into(),
            description: description.into(),
            confirm_label: t.cloud.confirm,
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
            t.cancel,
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
            &dismiss,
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

    let picked = app.prompt_for_paths(ui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: None,
    });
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

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(module = "/src/import_export/browser.js")]
extern "C" {
    /// Picks one file and reads at most `max_bytes` of it: `{ name, bytes }`, or `null` when
    /// the picker is canceled.
    fn pick_file_head(accept: &str, max_bytes: usize) -> js_sys::Promise;
}

/// The browser file picker for one file. The read stops one byte past the license limit, so
/// the page can refuse a larger file without reading all of it.
#[cfg(target_arch = "wasm32")]
fn pick_file(app: &App) -> ui::Task<Picked> {
    use affine_client::remote::MAX_LICENSE_FILE_BYTES;

    let picked = pick_file_head(".lic,.license", MAX_LICENSE_FILE_BYTES + 1);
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
