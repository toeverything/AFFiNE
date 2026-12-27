//! The read-only `Billing` pages of an account and of a team workspace: the subscriptions and
//! the paged billing history. The pages have no upgrade, checkout, or management buttons.

use std::rc::Rc;

use affine_client::remote::{InvoiceInfo, InvoicePage, SubscriptionInfo};
use affine_i18n::Key;
use ui::prelude::FluentBuilder as _;
use ui::{
    App, Div, ElementId, Entity, FontWeight, InteractiveElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{
    MODAL_ID, SettingsModal,
    billing_format::{
        Tone, format_amount, format_day, interval_name, invoice_link, invoice_status, page_rows,
        plan_name, provider_name, status,
    },
    controls::{FocusStops, focus_stop_named, section},
    notifications_page::{error_line, settings_error_text},
    pages::Page,
};
use crate::{
    DesktopFlexExt as _, DesktopPalette,
    cloud::{
        BillingEntry, BillingTarget, ExternalUrlObserver, INVOICE_PAGE_SIZE, SettingsError,
        next_billing_view, view::action_button_with,
    },
};

/// Which billing pages the settings navigation shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct BillingPages {
    pub(super) account: bool,
    pub(super) workspace: bool,
    pub(super) license: bool,
}

/// The view tokens of the open settings modal: the token from when it opened, which the
/// navigation reads with, and the token from when it showed its page, which a page reads with.
/// Closing the modal drops them, so each opening and each other page reads once again.
#[derive(Clone, Copy, Debug)]
pub(super) struct BillingVisit {
    pub(super) open: u64,
    page: Option<Page>,
    pub(super) page_view: u64,
}

impl BillingVisit {
    pub(super) fn keyed(window: &mut Window, app: &mut App) -> Entity<Self> {
        window.use_keyed_state("desktop.settings.billing.visit", app, |_, _| {
            let open = next_billing_view();
            Self {
                open,
                page: None,
                page_view: open,
            }
        })
    }

    /// Take a new page token when the modal shows another page than before.
    pub(super) fn show(visit: &Entity<Self>, page: Page, app: &mut App) {
        visit.update(app, |visit, _| {
            if visit.page.is_some_and(|shown| shown != page) {
                visit.page_view = next_billing_view();
            }
            visit.page = Some(page);
        });
    }
}

/// What a billing page shows of one read: its data with the page it is for, the page of the
/// last read, whether a read runs, and the error of the last read.
pub(super) struct BillingView<T> {
    pub(super) data: Option<(u32, T)>,
    pub(super) requested_page: u32,
    pub(super) loading: bool,
    pub(super) error: Option<SettingsError>,
}

impl<T: Clone> BillingView<T> {
    pub(super) fn of(entry: Option<&BillingEntry<T>>) -> Option<Self> {
        entry.map(|entry| Self {
            data: entry.data.clone(),
            requested_page: entry.requested_page,
            loading: entry.loading,
            error: entry.error.clone(),
        })
    }

    fn map<U>(self, f: impl FnOnce(T) -> U) -> BillingView<U> {
        BillingView {
            data: self.data.map(|(page, data)| (page, f(data))),
            requested_page: self.requested_page,
            loading: self.loading,
            error: self.error,
        }
    }
}

/// Open `url` outside the app. A test or a gallery can watch it through the observer.
pub(crate) fn open_external(url: &str, app: &mut App) {
    if app.has_global::<ExternalUrlObserver>() {
        (app.global::<ExternalUrlObserver>().0)(url);
    }
    app.open_url(url);
}

/// A secondary button with a dynamic ID, as a focus stop unless it is disabled.
pub(super) fn page_button(
    id: SharedString,
    snapshot: ui::SnapshotId,
    label: &'static str,
    trailing: Option<&'static icons::IconDef>,
    disabled: bool,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    action: impl Fn(&mut App) + 'static,
) -> ui::Stateful<Div> {
    let button = action_button_with(
        ElementId::Name(id.clone()),
        snapshot,
        label,
        palette,
        false,
        disabled,
    )
    .gap(px(4.0))
    .flex_shrink(0.0)
    .children(trailing.map(|icon| {
        svg()
            .data(icon.svg.as_bytes())
            .size(px(16.0))
            .text_color(palette.icon_secondary)
    }));
    if disabled {
        return button;
    }
    let stop = focus_stop_named(ElementId::Name(id), stops, window, app);
    let focused = stop.handle.is_focused(window) && window.last_input_was_keyboard();
    let down_focus = stop.handle.clone();
    let action = Rc::new(action);
    let click = Rc::clone(&action);
    let key_stop = stop.clone();
    button
        .track_focus(&stop.handle)
        .snapshot_focused(stop.handle.is_focused(window))
        .relative()
        .when(focused, |el| el.border_color(palette.accent))
        .on_mouse_down(MouseButton::Left, move |_, window, app| {
            window.focus(&down_focus, app);
        })
        .on_click(move |_, _, app| click(app))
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
        .child(stop.probe())
}

/// A small status tag.
pub(super) fn tag(text: &'static str, tone: Tone, palette: DesktopPalette) -> Div {
    let (bg, fg) = match tone {
        Tone::Good => (palette.accent_soft, palette.accent),
        Tone::Alert => (palette.bg_pill, palette.danger),
        Tone::Neutral => (palette.bg_pill, palette.text_secondary),
    };
    div()
        .flex_shrink(0.0)
        .rounded(px(4.0))
        .px(px(6.0))
        .py(px(1.0))
        .text_size(px(12.0))
        .line_height(px(20.0))
        .font_weight(FontWeight::MEDIUM)
        .bg(bg)
        .text_color(fg)
        .child(text)
}

/// A bordered card for a plan or a license.
pub(super) fn card(snapshot: ui::SnapshotId, palette: DesktopPalette) -> Div {
    div()
        .snapshot(snapshot, Some(ui::snap_id!("{MODAL_ID}")))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .p(px(16.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
}

pub(super) fn secondary_line(text: impl Into<SharedString>, palette: DesktopPalette) -> Div {
    div()
        .min_w_0()
        .text_size(px(13.0))
        .line_height(px(20.0))
        .text_color(palette.text_secondary)
        .child(text.into())
}

/// The plan card of one subscription.
fn subscription_card(
    snapshot: ui::SnapshotId,
    sub: &SubscriptionInfo,
    locale: Locale,
    palette: DesktopPalette,
) -> Div {
    let (status_text, tone) = status(&sub.status, locale);
    let mut terms = vec![interval_name(&sub.interval, locale).to_owned()];
    terms.extend(
        sub.provider
            .as_ref()
            .map(|p| provider_name(p, locale).to_owned()),
    );
    let mut dates = vec![affine_i18n::cloud_billing_started(
        locale,
        &format_day(sub.start_ms),
    )];
    if let Some(ms) = sub.canceled_ms {
        dates.push(affine_i18n::cloud_billing_canceled(locale, &format_day(ms)));
    }
    if let Some(ms) = sub.next_bill_ms {
        dates.push(affine_i18n::cloud_billing_renews(locale, &format_day(ms)));
    } else if let Some(ms) = sub.end_ms {
        dates.push(affine_i18n::cloud_billing_ends(locale, &format_day(ms)));
    }
    card(snapshot, palette)
        .snapshot_text(ui::snap_id!(
            "{} · {status_text}",
            plan_name(sub.plan, locale)
        ))
        .child(secondary_line(
            Key::CloudBillingCurrentPlan.t(locale),
            palette,
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(16.0))
                        .line_height(px(24.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(plan_name(sub.plan, locale)),
                )
                .child(tag(status_text, tone, palette)),
        )
        .child(secondary_line(terms.join(" · "), palette))
        .child(secondary_line(dates.join(" · "), palette))
}

impl SettingsModal {
    /// Which billing pages show. It starts the reads that decide it: the role of the account in
    /// the active cloud workspace, the capabilities of a server whose registry entry has none,
    /// and the first billing page of an owned workspace, which tells whether it is a team. It
    /// also reads the account billing, which gives the plan badge of the account card.
    pub(super) fn billing_pages(&self, open: u64, app: &mut App) -> BillingPages {
        self.load_workspace_role(app);
        let shell = self.shell.read(app);
        let read_caps = shell.capability_read_scope().is_some();
        let now_ms = shell.cloud_now_ms();
        let probe_account = shell.account_billing_key().is_some_and(|key| {
            BillingEntry::needs_read(&shell.cloud.billing.account, &key, open, now_ms)
        });
        let probe_team = shell.workspace_billing_key().is_some_and(|key| {
            BillingEntry::needs_read(&shell.cloud.billing.workspace, &key, open, now_ms)
        });
        let pages = BillingPages {
            account: shell.account_billing_key().is_some(),
            workspace: shell.workspace_billing_visible(),
            license: shell.license_key().is_some(),
        };
        if read_caps || probe_account || probe_team {
            self.shell.update(app, |shell, cx| {
                if read_caps {
                    shell.request_server_capabilities(cx);
                }
                if probe_account {
                    let page = shell
                        .account_billing_key()
                        .and_then(|key| BillingEntry::of(&shell.cloud.billing.account, &key))
                        .and_then(|entry| entry.data.as_ref())
                        .map_or(0, |(page, _)| *page);
                    shell.fetch_billing(BillingTarget::Account, page, open, cx);
                }
                if probe_team {
                    // Only a read of this workspace keeps its page: another workspace starts at
                    // its first page.
                    let page = shell
                        .workspace_billing_key()
                        .and_then(|key| BillingEntry::of(&shell.cloud.billing.workspace, &key))
                        .and_then(|entry| entry.data.as_ref())
                        .map_or(0, |(page, _)| *page);
                    shell.fetch_billing(BillingTarget::Workspace, page, open, cx);
                }
            });
        }
        pages
    }

    pub(super) fn billing_sections(
        &self,
        page: Page,
        selection: &Entity<Page>,
        locale: Locale,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let view_token = BillingVisit::keyed(window, app).read(app).page_view;
        let shell = self.shell.read(app);
        let now_ms = shell.cloud_now_ms();
        match page {
            Page::Billing => {
                let Some(key) = shell.account_billing_key() else {
                    return Vec::new();
                };
                let entry = &shell.cloud.billing.account;
                let stale = BillingEntry::needs_read(entry, &key, view_token, now_ms);
                let view = BillingView::of(BillingEntry::of(entry, &key))
                    .map(|view| view.map(|data| (data.subscriptions, data.invoices)));
                let target = (BillingTarget::Account, view_token, stale);
                let mut sections = self.contributed_settings_sections(
                    crate::SettingsSectionAnchor::BillingBeforePlans,
                    selection,
                    stops,
                    window,
                    app,
                );
                sections.extend(self.plan_and_history(target, view, locale, stops, window, app));
                sections
            }
            Page::WorkspaceBilling => {
                let Some(key) = shell.workspace_billing_key() else {
                    return Vec::new();
                };
                let entry = &shell.cloud.billing.workspace;
                let stale = BillingEntry::needs_read(entry, &key, view_token, now_ms);
                let view = BillingView::of(BillingEntry::of(entry, &key)).map(|view| {
                    view.map(|data| (data.subscription.into_iter().collect(), data.invoices))
                });
                let target = (BillingTarget::Workspace, view_token, stale);
                self.plan_and_history(target, view, locale, stops, window, app)
            }
            _ => self.license_sections(view_token, locale, stops, window, app),
        }
    }

    /// The plan section and the billing history of `target`. Invoices show without any
    /// subscription, such as the past invoices of an account on the Free plan.
    fn plan_and_history(
        &self,
        (target, view_token, stale): (BillingTarget, u64, bool),
        view: Option<BillingView<(Vec<SubscriptionInfo>, InvoicePage)>>,
        locale: Locale,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        let (runtime_prefix, prefix) = match target {
            BillingTarget::Account => ("settings-billing", "desktop.settings.billing"),
            _ => (
                "settings-workspace-billing",
                "desktop.settings.workspace_billing",
            ),
        };
        if stale {
            // A reopened or newly shown page reads its shown page again and keeps showing it.
            let page = view
                .as_ref()
                .and_then(|view| view.data.as_ref())
                .map_or(0, |(page, _)| *page);
            self.shell.update(app, |shell, cx| {
                shell.fetch_billing(target, page, view_token, cx)
            });
        }
        let Some(view) = view else {
            return vec![section(
                Some(Key::CloudBillingInformation.t(locale)),
                [loading(ui::snap_id!("{prefix}.loading"), locale, palette)],
                palette,
            )];
        };
        let mut info = Vec::new();
        if let Some(error) = &view.error {
            let target = (target, view_token);
            info.push(self.error_row(
                (runtime_prefix, prefix),
                target,
                &view,
                error,
                locale,
                stops,
                window,
                app,
            ));
        }
        let Some((page, (subscriptions, invoices))) = view.data else {
            if view.error.is_none() {
                info.push(loading(ui::snap_id!("{prefix}.loading"), locale, palette));
            }
            return vec![section(
                Some(Key::CloudBillingInformation.t(locale)),
                info,
                palette,
            )];
        };
        if subscriptions.is_empty() {
            info.push(
                secondary_line(
                    match target {
                        BillingTarget::Account => Key::CloudBillingFreePlan.t(locale),
                        _ => Key::CloudBillingNoWorkspacePlan.t(locale),
                    },
                    palette,
                )
                .snapshot(
                    ui::snap_id!("{prefix}.no_plan"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                ),
            );
        }
        info.extend(subscriptions.iter().enumerate().map(|(index, sub)| {
            subscription_card(ui::snap_id!("{prefix}.plan.{index}"), sub, locale, palette)
        }));
        let history = self.history(
            (runtime_prefix, prefix),
            (target, view_token),
            page,
            &invoices,
            view.loading,
            locale,
            stops,
            window,
            app,
        );
        vec![
            section(Some(Key::CloudBillingInformation.t(locale)), info, palette),
            section(Some(Key::CloudBillingHistory.t(locale)), history, palette),
        ]
    }

    pub(super) fn error_row<T>(
        &self,
        (runtime_prefix, prefix): (&'static str, &'static str),
        (target, view_token): (BillingTarget, u64),
        view: &BillingView<T>,
        error: &SettingsError,
        locale: Locale,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let page = view.requested_page;
        let shell = self.shell.downgrade();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(error_line(
                ui::snap_id!("{prefix}.error"),
                settings_error_text(error, locale),
                palette,
            ))
            .child(page_button(
                format!("{runtime_prefix}.retry").into(),
                ui::snap_id!("{prefix}.retry"),
                Key::CloudBillingRetry.t(locale),
                None,
                view.loading,
                palette,
                stops,
                window,
                app,
                move |app| {
                    let _ = shell.update(app, |shell, cx| {
                        shell.fetch_billing(target, page, view_token, cx)
                    });
                },
            ))
    }

    /// The invoices of one page with their range and page buttons.
    fn history(
        &self,
        (runtime_prefix, prefix): (&'static str, &'static str),
        (target, view_token): (BillingTarget, u64),
        page: u32,
        invoices: &InvoicePage,
        loading: bool,
        locale: Locale,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        if page == 0 && invoices.total_count == 0 {
            return vec![
                secondary_line(Key::CloudBillingNoInvoices.t(locale), palette).snapshot(
                    ui::snap_id!("{prefix}.no_invoices"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                ),
            ];
        }
        // `InvoiceInfo::id` is unique within one page only, so the rows are keyed by their
        // place on the shown page.
        let mut rows: Vec<Div> = invoices
            .items
            .iter()
            .enumerate()
            .map(|(index, invoice)| {
                self.invoice_row(
                    (runtime_prefix, prefix),
                    index,
                    invoice,
                    locale,
                    stops,
                    window,
                    app,
                )
            })
            .collect();
        // A page past the first keeps its page buttons, also when the history shrank.
        if page > 0 || invoices.total_count > INVOICE_PAGE_SIZE {
            let range = page_rows(
                page,
                invoices.items.len(),
                invoices.total_count,
                INVOICE_PAGE_SIZE,
            )
            .map(|(start, end)| {
                affine_i18n::cloud_billing_page_range(locale, &start, &end, &invoices.total_count)
            });
            let has_next = (page + 1).saturating_mul(INVOICE_PAGE_SIZE) < invoices.total_count;
            let (prev_shell, next_shell) = (self.shell.downgrade(), self.shell.downgrade());
            let previous = page_button(
                format!("{runtime_prefix}.previous").into(),
                ui::snap_id!("{prefix}.previous"),
                Key::CloudBillingPrevious.t(locale),
                None,
                loading || page == 0,
                palette,
                stops,
                window,
                app,
                move |app| {
                    let _ = prev_shell.update(app, |shell, cx| {
                        shell.fetch_billing(target, page.saturating_sub(1), view_token, cx)
                    });
                },
            );
            let next = page_button(
                format!("{runtime_prefix}.next").into(),
                ui::snap_id!("{prefix}.next"),
                Key::CloudBillingNext.t(locale),
                None,
                loading || !has_next,
                palette,
                stops,
                window,
                app,
                move |app| {
                    let _ = next_shell.update(app, |shell, cx| {
                        shell.fetch_billing(target, page + 1, view_token, cx)
                    });
                },
            );
            rows.push(
                div()
                    .snapshot(
                        ui::snap_id!("{prefix}.pagination"),
                        Some(ui::snap_id!("{MODAL_ID}")),
                    )
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .pt(px(4.0))
                    .child({
                        let range = range.unwrap_or_default();
                        secondary_line(range.clone(), palette)
                            .snapshot(
                                ui::snap_id!("{prefix}.range"),
                                Some(ui::snap_id!("{MODAL_ID}")),
                            )
                            .snapshot_text(range)
                    })
                    .child(div().flex().gap(px(8.0)).child(previous).child(next)),
            );
        }
        rows
    }

    fn invoice_row(
        &self,
        (runtime_prefix, prefix): (&'static str, &'static str),
        index: usize,
        invoice: &InvoiceInfo,
        locale: Locale,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let summary = format!(
            "{} · {}",
            invoice_status(&invoice.status, locale),
            format_amount(invoice.amount_cents, &invoice.currency)
        );
        let link = invoice_link(invoice.link.as_deref()).map(|url| {
            page_button(
                format!("{runtime_prefix}.invoice.{index}.open").into(),
                ui::snap_id!("{prefix}.invoice.{index}.open"),
                Key::CloudBillingViewInvoice.t(locale),
                Some(&icons::OPEN_IN_NEW),
                false,
                palette,
                stops,
                window,
                app,
                move |app| open_external(&url, app),
            )
        });
        let failed = invoice.last_payment_error.is_some().then(|| {
            div()
                .text_size(px(13.0))
                .line_height(px(20.0))
                .text_color(palette.danger)
                .child(Key::CloudBillingPaymentFailed.t(locale))
        });
        div()
            .snapshot(
                ui::snap_id!("{prefix}.invoice.{index}"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .snapshot_text(summary.clone())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .min_h(px(44.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format_day(invoice.created_at_ms)),
                    )
                    .child(secondary_line(summary, palette))
                    .children(failed),
            )
            .children(link)
    }
}

pub(super) fn loading(snapshot: ui::SnapshotId, locale: Locale, palette: DesktopPalette) -> Div {
    secondary_line(Key::CloudBillingLoading.t(locale), palette)
        .snapshot(snapshot, Some(ui::snap_id!("{MODAL_ID}")))
}
