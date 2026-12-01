//! Cloud account settings.

use affine_client::auth::AccountAccess;
use ui::{
    App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, StyledImage, Window, div, px,
};

use super::{
    SettingsModal,
    controls::{FocusStops, focus_stop},
    i18n::SettingsStrings,
};
use crate::{DesktopFlexExt, cloud::view::action_button};

impl SettingsModal {
    pub(super) fn account_sections(
        &self,
        labels: &SettingsStrings,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let [
            _,
            _,
            intro,
            sign_in,
            sign_out,
            signed_in,
            locked,
            expired,
            server,
        ] = labels.account;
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
        let palette = self.palette;
        let mut card = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .p(px(16.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.border);
        if let Some(scope) = &active {
            let profile = view
                .cloud
                .accounts
                .get(scope)
                .and_then(|account| account.profile.as_ref());
            let email = profile
                .and_then(|profile| profile.email.as_deref())
                .unwrap_or(&scope.user_id);
            let name = profile
                .and_then(|profile| profile.name.as_deref())
                .unwrap_or(email);
            let avatar = name
                .trim()
                .chars()
                .next()
                .map(|ch| ch.to_uppercase().collect::<String>())
                .unwrap_or_else(|| "?".to_owned());
            card = card
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(10.0))
                        .child(
                            div()
                                .size(px(32.0))
                                .flex_shrink(0.0)
                                .rounded(px(16.0))
                                .bg(palette.accent_soft)
                                .text_color(palette.text_primary)
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(avatar),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .child(name.to_owned())
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(palette.text_secondary)
                                        .child(email.to_owned()),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(format!("{server} {}", scope.origin)),
                );
        }
        let message = match access {
            AccountAccess::Active => signed_in,
            AccountAccess::VaultLocked => locked,
            AccountAccess::ReauthRequired => expired,
            AccountAccess::Sealed | AccountAccess::SignedOut => intro,
        };
        card = card.child(
            div()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(message),
        );
        if let Some(error) = &view.cloud.error {
            card = card.child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.danger)
                    .child(error.clone()),
            );
        }
        if access != AccountAccess::VaultLocked {
            let weak = self.shell.downgrade();
            let active_for_btn = active.clone();
            let activate = move |app: &mut App| {
                let _ = weak.update(app, |shell, cx| match (&active_for_btn, access) {
                    (Some(scope), AccountAccess::Active) => {
                        shell.request_sign_out(scope.clone(), cx)
                    }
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
                    action_button(
                        id,
                        if access == AccountAccess::Active {
                            sign_out
                        } else {
                            sign_in
                        },
                        palette,
                        access != AccountAccess::Active,
                        busy,
                    )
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
        let mut sections = vec![card];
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
            sections
                .push(self.account_profile_section(labels, scope, &settings, stops, window, app));
            sections
                .push(self.account_sign_in_section(labels, scope, &settings, stops, window, app));
            sections.push(self.account_storage_section(scope, sec.as_ref(), stops, window, app));
            sections.push(self.account_devices_section(
                scope,
                current_sid.as_deref(),
                sec.as_ref(),
                stops,
                window,
                app,
            ));
            sections.push(self.account_delete_section(
                labels.cloud,
                scope,
                known_email,
                stops,
                window,
                app,
            ));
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
        avatar_url: Option<String>,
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
                        avatar_url: profile.avatar_url.clone(),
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
        let locale = crate::i18n::Locale::parse(&modal.shell.read(app).state().display_language);
        let is_profile = self.opens_account();
        let (name, subtitle, avatar, scope) = match self {
            Self::Pending => return None,
            Self::SignIn(scope) => (
                crate::i18n::settings_sign(locale).to_owned(),
                crate::i18n::sync_affine_cloud(locale).to_owned(),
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
                avatar_url,
            } => {
                let letter = initial(&name);
                let fallback = move || {
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(letter.clone())
                        .into_any_element()
                };
                let content = match avatar_url
                    .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
                {
                    Some(url) => ui::img(url)
                        .size_full()
                        .object_fit(ui::ObjectFit::Cover)
                        .with_fallback(fallback.clone())
                        .with_loading(fallback)
                        .into_any_element(),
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
            .snapshot_text(format!("{name}\n{subtitle}"))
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
                            .text_size(px(14.0))
                            .line_height(px(22.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(name),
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
