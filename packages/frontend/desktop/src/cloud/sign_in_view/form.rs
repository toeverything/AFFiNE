//! Sign-in form fields and input rendering for `CloudModal`.

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use ui::prelude::FluentBuilder as _;
use ui::{
    App, Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{Action, CloudDialog, CloudModal, CloudTextInput, MODAL_ID, SignInButton, SignInCtx};
use crate::{DesktopFlexExt, DesktopShellView};

#[derive(Clone, Copy)]
pub(super) enum Field {
    Email,
    Password,
    Code,
    Server,
}

struct FieldSpec {
    id: &'static str,
    label_snapshot: ui::SnapshotId,
    submit_id: &'static str,
    submit_snapshot: ui::SnapshotId,
    label: &'static str,
    placeholder: &'static str,
    submit_label: &'static str,
}

impl Field {
    fn spec(self, locale: Locale) -> FieldSpec {
        match self {
            Self::Email => FieldSpec {
                id: "desktop.shell.cloud_email",
                label_snapshot: ui::snap_id!("desktop.shell.cloud_email.label"),
                submit_id: "Continue with email",
                submit_snapshot: ui::snap_id!("Continue with email"),
                label: Key::CloudSignInEmailLabel.t(locale),
                placeholder: Key::CloudSignInEmailPlaceholder.t(locale),
                submit_label: Key::CloudSignInEmailContinue.t(locale),
            },
            Self::Password => FieldSpec {
                id: "desktop.shell.cloud_password",
                label_snapshot: ui::snap_id!("desktop.shell.cloud_password.label"),
                submit_id: "Sign in",
                submit_snapshot: ui::snap_id!("Sign in"),
                label: Key::CloudSignInPasswordLabel.t(locale),
                placeholder: Key::CloudSignInPasswordLabel.t(locale),
                submit_label: Key::CloudSignInSignInTitle.t(locale),
            },
            Self::Code => FieldSpec {
                id: "desktop.shell.cloud_code",
                label_snapshot: ui::snap_id!("desktop.shell.cloud_code.label"),
                submit_id: "Verify code",
                submit_snapshot: ui::snap_id!("Verify code"),
                label: Key::CloudSignInCodeLabel.t(locale),
                placeholder: Key::CloudSignInCodeLabel.t(locale),
                submit_label: Key::CloudSignInCodeContinue.t(locale),
            },
            Self::Server => FieldSpec {
                id: "desktop.shell.cloud_origin",
                label_snapshot: ui::snap_id!("desktop.shell.cloud_origin.label"),
                submit_id: "Add server",
                submit_snapshot: ui::snap_id!("Add server"),
                label: Key::CloudSignInServerUrlLabel.t(locale),
                placeholder: "https://your-server.com",
                submit_label: Key::CloudSignInServerConnect.t(locale),
            },
        }
    }

    fn submit(
        self,
        shell: &mut DesktopShellView,
        value: String,
        cx: &mut Context<DesktopShellView>,
    ) {
        if value.is_empty() && !matches!(self, Self::Email) {
            return;
        }
        let action = match self {
            Self::Email => Action::Email(value),
            Self::Password => Action::Password(value),
            Self::Code => Action::Code(value),
            Self::Server => return shell.add_cloud_server(value, cx),
        };
        shell.submit_cloud_sign_in(action, cx);
    }
}

impl CloudModal {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn field(
        &self,
        kind: Field,
        value: &str,
        disabled: bool,
        error: Option<String>,
        ctx: SignInCtx<'_>,
        window: &mut Window,
        app: &mut App,
    ) -> impl IntoElement + use<> {
        let locale = self.shell.read(app).state.locale();
        let FieldSpec {
            id,
            label_snapshot,
            submit_id,
            submit_snapshot,
            label,
            placeholder,
            submit_label,
        } = kind.spec(locale);
        let secret = matches!(kind, Field::Password);
        let palette = self.palette;
        let shell = self.shell.downgrade();
        let edit_shell = shell.clone();
        let is_email = matches!(kind, Field::Email);
        let mounted = Cell::new(false);
        let key =
            ui::ElementId::NamedInteger(id.into(), self.shell.read(app).cloud.dialog_revision);
        let input = window.use_keyed_state(key.clone(), app, |_, cx| {
            mounted.set(true);
            CloudTextInput::new(
                key,
                ui::snap_id!("{id}"),
                value,
                placeholder,
                secret,
                palette,
                cx,
            )
        });
        let tokens = ctx.tokens;
        let input_theme = tokens.input_theme();
        input.update(app, |input, _| {
            input.sync_sign_in_themed(
                disabled,
                palette,
                input_theme,
                placeholder,
                error.is_some(),
                Rc::new(move |value, _, app| {
                    let _ = shell.update(app, |shell, cx| kind.submit(shell, value, cx));
                }),
                Rc::new(move |value, _, app| {
                    let _ = edit_shell.update(app, |shell, cx| {
                        if is_email
                            && let Some(CloudDialog::SignIn {
                                email, oauth_error, ..
                            }) = &mut shell.cloud.dialog
                        {
                            *email = value.to_owned();
                            *oauth_error = false;
                        }
                        if !shell.cloud.busy {
                            shell.cloud.error = None;
                        }
                        cx.notify();
                    });
                }),
            );
        });
        let field = input.read(app);
        if !disabled && (mounted.get() || self.shell.read(app).cloud_focus.is_focused(window)) {
            window.focus(&field.focus().clone(), app);
        }
        let field = input.read(app);
        let empty = field.text().is_empty();
        let reveal =
            secret.then(|| ctx.password_toggle(input.clone(), field.password_visible(), disabled));
        let submitted = input.clone();
        let submit_shell = self.shell.downgrade();
        let button_disabled = if is_email {
            disabled
        } else {
            disabled || empty
        };
        let button = ctx
            .button(
                submit_id,
                submit_snapshot,
                submit_label,
                None,
                if is_email {
                    SignInButton::EmailContinue
                } else {
                    SignInButton::Primary
                },
                button_disabled,
            )
            .when(is_email, |button| {
                button.child(
                    svg()
                        .data(icons::ARROW_RIGHT_BIG.svg.as_bytes())
                        .size(px(20.0))
                        .text_color(if disabled {
                            palette.text_secondary
                        } else {
                            tokens.blue
                        }),
                )
            })
            .when(!button_disabled, |button| {
                button.on_click(move |_, _, app| {
                    if let Some(value) = submitted.read(app).submission() {
                        let _ = submit_shell.update(app, |shell, cx| kind.submit(shell, value, cx));
                    }
                })
            });
        let focus = input.read(app).focus().clone();
        let input = input.into_any_element();
        let input = match &self.scroll {
            Some(scroll) => scroll.track(input, focus).into_any_element(),
            None => input,
        };
        div()
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .gap(px(8.0))
            .child(
                div()
                    .snapshot(label_snapshot, Some(ui::snap_id!("{MODAL_ID}")))
                    .snapshot_text(label)
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .font_weight(ui::FontWeight::SEMIBOLD)
                    .text_color(tokens.label_color)
                    .child(label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().flex_1().min_w_0().child(input))
                    .children(reveal),
            )
            .children(error.map(|error| ctx.error(error)))
            .child(button)
    }
}
