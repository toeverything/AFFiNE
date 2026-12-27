//! Cloud account settings.

use affine_client::{
    auth::AccountAccess,
    remote::{BillingInterval, CloudPlan, SubscriptionStatus},
};
use affine_i18n::Key;
use ui::{
    App, Div, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_i18n::Locale;

use super::{
    SettingsModal,
    controls::{FocusStops, focus_stop, section},
    navigation::action,
};
use crate::{
    DesktopFlexExt,
    cloud::{BillingEntry, avatar_image, view::action_button},
};

impl SettingsModal {
    pub(super) fn account_sections(
        &self,
        selection: &Entity<super::Page>,
        locale: Locale,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let intro = Key::SettingsGeneralAccountSignedOutHint.t(locale);
        let sign_in = Key::SettingsGeneralAccountSignIn.t(locale);
        let sign_out = Key::SettingsGeneralAccountSignOut.t(locale);
        let locked = Key::SettingsGeneralAccountKeychainLocked.t(locale);
        let expired = Key::SettingsGeneralAccountSessionExpired.t(locale);
        let view = self.shell.read(app);
        let active = view.cloud.active_scope.clone();
        let access = active
            .as_ref()
            .map_or(AccountAccess::SignedOut, |scope| view.cloud.access(scope));
        if access == AccountAccess::Active
            && let Some(scope) = active.as_ref()
        {
            super::account_security::ensure_loaded(&self.shell, scope, app);
        }
        let view = self.shell.read(app);
        let busy = view.cloud_action_busy();
        let error = view.cloud.error.clone();
        let palette = self.palette;
        let mut card = div().w_full().flex().flex_col().gap(px(12.0));
        let message = match access {
            AccountAccess::Active => "",
            AccountAccess::VaultLocked => locked,
            AccountAccess::ReauthRequired => expired,
            AccountAccess::Sealed | AccountAccess::SignedOut => intro,
        };
        if access != AccountAccess::Active {
            card = card.child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(message),
            );
        }
        if let Some(message) = &error {
            card = card.child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.danger)
                    .child(message.clone()),
            );
        }
        if matches!(
            access,
            AccountAccess::SignedOut | AccountAccess::Sealed | AccountAccess::ReauthRequired
        ) {
            let weak = self.shell.downgrade();
            let active_for_btn = active.clone();
            let activate = move |app: &mut App| {
                let _ = weak.update(app, |shell, cx| match (&active_for_btn, access) {
                    (Some(scope), AccountAccess::ReauthRequired) => {
                        shell.open_cloud_sign_in(None, Some(scope.clone()), String::new(), cx)
                    }
                    _ => shell.open_cloud_sign_in(None, None, String::new(), cx),
                });
            };
            let activate_key = activate.clone();
            let id = "desktop.settings.account.action";
            let stop = focus_stop(id, stops, window, app);
            card = card.child(
                div().flex().child(
                    action_button(id, sign_in, palette, true, busy)
                        .track_focus(&stop.handle)
                        .on_key_down(move |event, window, app| {
                            if !busy && matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                activate_key(app);
                                window.prevent_default();
                                app.stop_propagation();
                            }
                        })
                        .on_click(move |_, _, app| {
                            if !busy {
                                activate(app);
                            }
                        }),
                ),
            );
        }
        let show_status = access != AccountAccess::Active || error.is_some();
        let mut sections = Vec::new();
        if access == AccountAccess::Active
            && let Some(scope) = active.as_ref()
        {
            let (sec, current_sid) = {
                let view = self.shell.read(app);
                (
                    view.cloud.account_security.get(scope).cloned(),
                    view.cloud.current_session_id(scope).map(str::to_owned),
                )
            };
            let settings = self
                .shell
                .read(app)
                .cloud
                .settings
                .accounts
                .get(scope)
                .cloned()
                .unwrap_or_default();
            let known_email =
                super::account_delete::account_email(self.shell.read(app), scope).is_some();
            let language = &self.shell.read(app).state.display_language;
            let desc = Key::ShellSurfaceSignOutDesc.t(Locale::parse(language));
            sections
                .push(self.account_profile_section(locale, scope, &settings, stops, window, app));
            if show_status {
                sections.push(section(None, [card], palette));
            }
            sections
                .push(self.account_sign_in_section(locale, scope, &settings, stops, window, app));
            sections.push(self.account_storage_section(scope, sec.as_ref(), stops, window, app));
            sections.extend(self.contributed_settings_sections(
                crate::SettingsSectionAnchor::AccountAfterStorage,
                selection,
                stops,
                window,
                app,
            ));
            sections.push(self.account_devices_section(
                scope,
                current_sid.as_deref(),
                sec.as_ref(),
                stops,
                window,
                app,
            ));
            let sign_out_scope = scope.clone();
            let shell = self.shell.clone();
            sections.push(section(
                None,
                [div().child(
                    action(
                        "desktop.settings.account.action",
                        palette,
                        stops,
                        window,
                        app,
                        move |_, app| {
                            shell.update(app, |view, cx| {
                                if view.cloud.active_scope.as_ref() == Some(&sign_out_scope)
                                    && view.cloud.access(&sign_out_scope) == AccountAccess::Active
                                    && !view.cloud_action_busy()
                                {
                                    view.request_sign_out(sign_out_scope.clone(), cx);
                                }
                            });
                        },
                    )
                    .snapshot_text(sign_out)
                    .w_full()
                    .justify_between()
                    .px(px(12.0))
                    .py(px(8.0))
                    .opacity(if busy { 0.5 } else { 1.0 })
                    .child(
                        div().flex().flex_col().gap(px(3.0)).child(sign_out).child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .child(desc),
                        ),
                    )
                    .child(
                        svg()
                            .data(ui_tokens::icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                            .size(px(16.0))
                            .text_color(palette.text_secondary),
                    ),
                )],
                palette,
            ));
            sections.push(self.account_delete_section(
                locale,
                scope,
                known_email,
                stops,
                window,
                app,
            ));
        } else {
            sections.push(card);
        }
        sections
    }
}

pub(super) enum AccountCard {
    Pending,
    SignIn(Option<affine_store::AccountScope>),
    Profile {
        name: String,
        email: String,
        avatar: Option<std::sync::Arc<ui::RenderImage>>,
        /// The plan badge, once a billing read of the account answered.
        plan: Option<PlanBadge>,
    },
    Locked,
}

impl AccountCard {
    pub(super) fn of(shell: &crate::DesktopShellView) -> Self {
        let cloud = &shell.cloud;
        let active = cloud.active_scope.as_ref();
        match active.map(|scope| cloud.access(scope)) {
            Some(AccountAccess::Active) => match active
                .and_then(|scope| cloud.accounts.get(scope))
                .and_then(|account| account.profile.as_ref())
            {
                Some(profile) => {
                    let email = profile.email.clone().unwrap_or_else(|| profile.id.clone());
                    let name = profile.name.clone().unwrap_or_else(|| email.clone());
                    Self::Profile {
                        name,
                        email,
                        avatar: active.and_then(|scope| cloud.account_avatar_image(scope)),
                        plan: PlanBadge::of(shell),
                    }
                }
                None => Self::Pending,
            },
            Some(AccountAccess::VaultLocked) => Self::Locked,
            _ if cloud.busy => Self::Pending,
            Some(AccountAccess::ReauthRequired) => Self::SignIn(active.cloned()),
            _ => Self::SignIn(None),
        }
    }

    /// Whether the settings list the notification mails: for an active account, and for one
    /// that must sign in again, whose page asks for the sign-in.
    pub(super) fn shows_notifications(&self) -> bool {
        matches!(self, Self::Profile { .. } | Self::SignIn(Some(_)))
    }

    pub(super) fn opens_account(&self) -> bool {
        matches!(self, Self::Profile { .. } | Self::Locked)
    }

    pub(super) fn render(
        self,
        modal: &SettingsModal,
        page: super::Page,
        selection: &ui::Entity<super::Page>,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Option<ui::Stateful<Div>> {
        use super::{
            Page,
            navigation::{action, select},
            workspace_profile::initial,
        };

        let palette = modal.palette;
        let locale = modal.shell.read(app).state().locale();
        let is_profile = self.opens_account();
        let plan = match &self {
            Self::Profile { plan, .. } => *plan,
            _ => None,
        };
        let tokens = crate::theme_tokens_for(modal.shell.read(app).state().theme);
        let (name, subtitle, avatar, scope) = match self {
            Self::Pending => return None,
            Self::SignIn(scope) => (
                Key::CollabLocalShareSettingsSign.t(locale).to_owned(),
                Key::CollabLocalShareSyncAffineCloud.t(locale).to_owned(),
                // The signed-out avatar of `0.27.5`: `--affine-white` behind the logo, and the
                // logo and the outline in `--affine-icon-secondary`.
                div()
                    .bg(palette.white)
                    .border_1()
                    .border_color(palette.icon_secondary)
                    .pb(px(2.0))
                    .child(
                        ui::svg()
                            .data(ui_tokens::icons::LOGO_1.svg.as_bytes())
                            .size(px(20.0))
                            .text_color(palette.icon_secondary),
                    ),
                scope,
            ),
            Self::Profile {
                name,
                email,
                avatar,
                ..
            } => {
                let letter = initial(&name);
                let fallback = || {
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(letter)
                        .into_any_element()
                };
                let content = match avatar {
                    Some(image) => avatar_image(image, 28.0).into_any_element(),
                    None => fallback(),
                };
                (
                    name,
                    email,
                    div()
                        .bg(palette.accent_soft)
                        .overflow_hidden()
                        .child(content),
                    None,
                )
            }
            Self::Locked => (
                "Account".to_owned(),
                "Credential store locked".to_owned(),
                div().bg(palette.accent_soft).child("?"),
                None,
            ),
        };
        let shell = modal.shell.downgrade();
        let badge = plan.map(|plan| plan_badge(plan, tokens, selection));
        let selection = selection.clone();
        Some(
            action(
                Page::Account.id(),
                palette,
                stops,
                window,
                app,
                move |_, app| {
                    if is_profile {
                        select(&selection, Page::Account, app);
                    } else {
                        let _ = shell.update(app, |shell, cx| {
                            shell.open_cloud_sign_in(None, scope.clone(), String::new(), cx);
                        });
                    }
                },
            )
            .snapshot_text(ui::snap_id!("{name}\n{subtitle}"))
            .bg(if page == Page::Account {
                palette.hover_color
            } else {
                ui::transparent_black()
            })
            .gap(px(10.0))
            .px(px(8.0))
            .py(px(4.0))
            .child(
                avatar
                    .size(px(28.0))
                    .flex_shrink(0.0)
                    .rounded(px(14.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(14.0))
                                    .line_height(px(22.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(name),
                            )
                            .children(badge),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(20.0))
                            .text_color(palette.text_secondary)
                            .truncate()
                            .child(subtitle),
                    ),
            ),
        )
    }
}

/// Web `UserPlanButton`: the plan of the account, shown once its billing read answered.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PlanBadge {
    Free,
    Pro,
    /// A lifetime `Pro` subscription.
    Believer,
}

impl PlanBadge {
    /// The badge of the active account from its last billing read. No read, or one that
    /// still runs or failed, gives no badge.
    fn of(shell: &crate::DesktopShellView) -> Option<Self> {
        let key = shell.account_billing_key()?;
        let (_, billing) = BillingEntry::of(&shell.cloud.billing.account, &key)?
            .data
            .as_ref()?;
        let pro = billing.subscriptions.iter().find(|sub| {
            sub.plan == CloudPlan::Pro
                && matches!(
                    sub.status,
                    SubscriptionStatus::Active | SubscriptionStatus::Trialing
                )
        });
        Some(match pro {
            Some(sub) if sub.interval == BillingInterval::Lifetime => Self::Believer,
            Some(_) => Self::Pro,
            None => Self::Free,
        })
    }

    /// The Web label, which is the same in every language.
    fn label(self) -> &'static str {
        match self {
            Self::Free => "Free",
            Self::Pro => "Pro",
            Self::Believer => "Believer",
        }
    }
}

/// A `16px` pill beside the account name that opens the `Billing` page. Its press target
/// reaches `4px` above and below it, which keeps the row height. On Web a `Believer` account
/// also has `data-is-pro`, and that later selector sets the `badge/pro` color.
fn plan_badge(
    plan: PlanBadge,
    tokens: &ui_tokens::ThemeTokens,
    selection: &ui::Entity<super::Page>,
) -> ui::Stateful<Div> {
    let token = match plan {
        PlanBadge::Free => "--affine-v2-badge-free",
        PlanBadge::Pro | PlanBadge::Believer => "--affine-v2-badge-pro",
    };
    let selection = selection.clone();
    let label = plan.label();
    let pill = div()
        .h(px(16.0))
        .px(px(4.0))
        .rounded(px(2.0))
        .flex()
        .items_center()
        .bg(crate::theme_color(
            tokens,
            token,
            ui_tokens::Rgba::new(41, 163, 250, 255),
        ))
        .text_color(ui::white())
        .text_size(px(10.0))
        .line_height(px(16.0))
        .font_weight(FontWeight::NORMAL)
        .child(label);
    div()
        .id("desktop.settings.account.plan")
        .snapshot(
            ui::snap_id!("desktop.settings.account.plan"),
            Some(ui::snap_id!("{}", super::MODAL_ID)),
        )
        .snapshot_text(label)
        .flex_shrink(0.0)
        .h(px(24.0))
        .min_w(px(24.0))
        .my(px(-4.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .on_click(move |_, _, app| {
            app.stop_propagation();
            super::navigation::select(&selection, super::Page::Billing, app);
        })
        .child(pill)
}
