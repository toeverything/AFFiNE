//! Cloud account settings.

use affine_client::auth::AccountAccess;
use ui::{
    App, Div, FontWeight, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, px,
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
        let busy = view.cloud.busy;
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
            let activate = move |app: &mut App| {
                let _ = weak.update(app, |shell, cx| match (&active, access) {
                    (Some(scope), AccountAccess::Active) => {
                        shell.sign_out_cloud(scope.clone(), None, cx)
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
        vec![card]
    }
}
