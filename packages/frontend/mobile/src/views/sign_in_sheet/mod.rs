//! Bottom sheets for cloud authentication (`SignInSheet`) and native self-hosted server addition
//! (`AddServerSheet`), sharing the single `MobileShellView` text-input & IME pipeline.

pub(crate) mod oauth;
mod server;
pub(crate) mod validation;

use affine_client::SignInStep;
use ui::{
    Context, Direction, ElementInputHandler, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, Window, canvas, div, px, svg,
};
use ui_tokens::icons;

use crate::{
    state::{CLOUD_FIELD_TEXT_SIZE, FieldScroll, MobileAppState, SignInField},
    strings::{MobileStrings, auth_settings::AuthSettingsStrings},
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    field_text::{FieldText, LineText, field_text},
    row_dir,
};

use self::{
    oauth::{render_oauth_section, resolve_oauth_providers},
    server::{email_banner, error_banner, render_server_selector},
};

pub(in crate::views) struct CloudFieldSpec<'a> {
    pub id: &'static str,
    pub which: SignInField,
    pub placeholder: &'static str,
    pub focused: bool,
    pub line: LineText<'a>,
    pub scroll: FieldScroll,
    pub scroll_slot: fn(&mut MobileAppState) -> &mut FieldScroll,
}

#[allow(clippy::too_many_arguments)]
pub(in crate::views) fn render_cloud_field(
    spec: CloudFieldSpec<'_>,
    accepts_input: bool,
    text_focus: &FocusHandle,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    render_cloud_field_styled(
        spec,
        false,
        accepts_input,
        text_focus,
        palette,
        dir,
        a11y_bounds,
        window,
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_cloud_field_styled(
    spec: CloudFieldSpec<'_>,
    has_error: bool,
    accepts_input: bool,
    text_focus: &FocusHandle,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let field_id = spec.id;
    let which = spec.which;
    let focused = spec.focused;
    let inner = field_text(
        FieldText {
            id: field_id,
            line: spec.line,
            placeholder: spec.placeholder,
            scroll: spec.scroll,
            scroll_slot: spec.scroll_slot,
        },
        palette,
        dir,
        window,
        cx,
    );

    let border_color = if has_error {
        palette.danger
    } else if focused {
        palette.accent
    } else {
        palette.border
    };

    let mut box_el = row_dir(dir)
        .id(field_id)
        .snapshot(field_id, Some("mobile.sheet.panel"))
        .relative()
        .w_full()
        .h(px(44.0))
        .flex_shrink(0.0)
        .px(px(12.0))
        .rounded(px(12.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(border_color)
        .overflow_hidden()
        .child(a11y_bounds_probe(field_id, a11y_bounds.clone()))
        .child(inner);

    if accepts_input {
        let entity = cx.entity();
        let handle = text_focus.clone();
        box_el = box_el.on_click(cx.listener(move |this, event, window, cx| {
            this.state.cloud.sign_in_focused_field = which;
            this.click_field(event, window, cx);
            cx.notify();
        }));
        if focused {
            box_el = box_el.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        window.handle_input(
                            &handle,
                            ElementInputHandler::new(bounds, entity.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .inset_0(),
            );
        }
    }
    box_el
}

pub(in crate::views) fn action_button(
    id: &'static str,
    label: &str,
    primary: bool,
    disabled: bool,
    palette: MobilePalette,
    a11y_bounds: &A11yBoundsMap,
) -> ui::Stateful<ui::Div> {
    let bg = if primary && !disabled {
        palette.accent
    } else {
        palette.bg_pill
    };
    let fg = if primary && !disabled {
        ui::white()
    } else if disabled {
        palette.text_muted
    } else {
        palette.text_primary
    };
    let mut btn = div()
        .id(id)
        .snapshot(id, Some("mobile.sheet.panel"))
        .relative()
        .w_full()
        .h(px(44.0))
        .flex_shrink(0.0)
        .px(px(14.0))
        .rounded(px(12.0))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .child(a11y_bounds_probe(id, a11y_bounds.clone()))
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(14.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(fg)
                .child(label.to_string()),
        );
    if !primary {
        btn = btn.border_1().border_color(palette.border);
    }
    btn
}

#[allow(clippy::too_many_arguments)]
pub(in crate::views) fn render_sign_in_content(
    state: &MobileAppState,
    compact: bool,
    now_ms: f64,
    accepts_input: bool,
    (text_focus, window_focused): (&FocusHandle, bool),
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let locale = state.locale();
    let auth_strings = AuthSettingsStrings::for_locale(locale);
    let vp_h: f32 = window.viewport_size().height.into();
    let full_width_oauth = !compact && vp_h >= 680.0;

    let mut left_items: Vec<ui::AnyElement> = Vec::new();
    let mut right_items: Vec<ui::AnyElement> = Vec::new();

    // Server selector card (official cloud + self-hosted entry always reachable on native).
    let server_list =
        render_server_selector(state, accepts_input, palette, dir, strings, a11y_bounds, cx);
    left_items.push(server_list.into_any_element());

    let step = state
        .cloud
        .sign_in_step()
        .cloned()
        .unwrap_or(SignInStep::Idle);
    let focused_field = state.cloud.sign_in_focused_field;
    let has_error = state.cloud.sign_in_error.is_some();
    let sign_in_busy = state.cloud.native_sign_in_busy || state.cloud.cloud_request_in_flight;

    match step {
        SignInStep::Idle | SignInStep::WaitingOAuth { .. } | SignInStep::Authenticated => {
            let providers = resolve_oauth_providers(state.cloud.selected_server_entry());
            right_items.extend(render_oauth_section(
                &providers,
                compact,
                full_width_oauth,
                accepts_input,
                sign_in_busy,
                locale,
                palette,
                dir,
                auth_strings,
                a11y_bounds,
                cx,
            ));

            let email_field = render_cloud_field_styled(
                CloudFieldSpec {
                    id: "mobile.sheet.sign_in.email_field",
                    which: SignInField::Email,
                    placeholder: strings.email_placeholder,
                    focused: window_focused && focused_field == SignInField::Email,
                    line: LineText::from_field_state(
                        &state.cloud.email_field,
                        CLOUD_FIELD_TEXT_SIZE,
                        window_focused && focused_field == SignInField::Email,
                        false,
                    ),
                    scroll: state.cloud.email_field.scroll,
                    scroll_slot: |s| &mut s.cloud.email_field.scroll,
                },
                has_error,
                accepts_input,
                text_focus,
                palette,
                dir,
                a11y_bounds,
                window,
                cx,
            );
            let mut cont_btn = action_button(
                "mobile.sheet.sign_in.continue_btn",
                strings.continue_with_email,
                true,
                sign_in_busy,
                palette,
                a11y_bounds,
            );
            if accepts_input && !sign_in_busy {
                cont_btn = cont_btn.on_click(cx.listener(move |this, _, _, cx| {
                    this.submit_email_action(cx);
                    cx.notify();
                }));
            }
            right_items.push(email_field.into_any_element());
            if let Some(err) = &state.cloud.sign_in_error {
                right_items.push(error_banner(err, palette, dir).into_any_element());
            }
            right_items.push(cont_btn.into_any_element());
        }
        SignInStep::EnteringPassword { email } => {
            left_items.push(
                email_banner(
                    &email,
                    accepts_input,
                    palette,
                    dir,
                    strings,
                    a11y_bounds,
                    cx,
                )
                .into_any_element(),
            );
            let pw_visible = state.cloud.sign_in_password_visible;
            let pw_field = render_cloud_field_styled(
                CloudFieldSpec {
                    id: "mobile.sheet.sign_in.password_field",
                    which: SignInField::Password,
                    placeholder: strings.password_placeholder,
                    focused: window_focused && focused_field == SignInField::Password,
                    line: LineText::from_field_state(
                        &state.cloud.password_field,
                        CLOUD_FIELD_TEXT_SIZE,
                        window_focused && focused_field == SignInField::Password,
                        !pw_visible,
                    ),
                    scroll: state.cloud.password_field.scroll,
                    scroll_slot: |s| &mut s.cloud.password_field.scroll,
                },
                has_error,
                accepts_input,
                text_focus,
                palette,
                dir,
                a11y_bounds,
                window,
                cx,
            );
            let mut toggle_pw = div()
                .id("mobile.sheet.sign_in.toggle_password_btn")
                .snapshot(
                    "mobile.sheet.sign_in.toggle_password_btn",
                    Some("mobile.sheet.panel"),
                )
                .relative()
                .w(px(44.0))
                .h(px(44.0))
                .flex_shrink(0.0)
                .rounded(px(12.0))
                .bg(palette.bg_canvas)
                .border_1()
                .border_color(palette.border)
                .flex()
                .items_center()
                .justify_center()
                .child(a11y_bounds_probe(
                    "mobile.sheet.sign_in.toggle_password_btn",
                    a11y_bounds.clone(),
                ))
                .child(
                    svg()
                        .data(if pw_visible {
                            icons::INVISIBLE.svg.as_bytes()
                        } else {
                            icons::VIEW.svg.as_bytes()
                        })
                        .w(px(18.0))
                        .h(px(18.0))
                        .text_color(palette.text_secondary),
                );
            if accepts_input {
                toggle_pw = toggle_pw.on_click(cx.listener(|this, _, _, cx| {
                    this.state.cloud.sign_in_password_visible =
                        !this.state.cloud.sign_in_password_visible;
                    cx.notify();
                }));
            }
            let pw_row = row_dir(dir)
                .w_full()
                .gap(px(8.0))
                .child(div().flex_1().min_w(px(0.0)).child(pw_field))
                .child(toggle_pw);

            let mut submit = action_button(
                "mobile.sheet.sign_in.submit_btn",
                strings.sign_in_submit,
                true,
                sign_in_busy,
                palette,
                a11y_bounds,
            );
            if accepts_input && !sign_in_busy {
                submit = submit.on_click(cx.listener(|this, _, _, cx| {
                    this.submit_sign_in_secret_action(cx);
                    cx.notify();
                }));
            }

            let mut forgot_btn = div()
                .id("mobile.sheet.sign_in.forgot_password_btn")
                .snapshot(
                    "mobile.sheet.sign_in.forgot_password_btn",
                    Some("mobile.sheet.panel"),
                )
                .relative()
                .w_full()
                .h(px(44.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .child(a11y_bounds_probe(
                    "mobile.sheet.sign_in.forgot_password_btn",
                    a11y_bounds.clone(),
                ))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(if sign_in_busy {
                            palette.text_muted
                        } else {
                            palette.accent
                        })
                        .child(auth_strings.forgot_password_code),
                );
            if accepts_input && !sign_in_busy {
                forgot_btn = forgot_btn.on_click(cx.listener(|this, _, _, cx| {
                    this.resend_code_action(cx);
                    cx.notify();
                }));
            }

            right_items.push(pw_row.into_any_element());
            if let Some(err) = &state.cloud.sign_in_error {
                right_items.push(error_banner(err, palette, dir).into_any_element());
            }
            right_items.push(submit.into_any_element());
            right_items.push(forgot_btn.into_any_element());
        }
        SignInStep::EnteringCode { email, .. } => {
            left_items.push(
                email_banner(
                    &email,
                    accepts_input,
                    palette,
                    dir,
                    strings,
                    a11y_bounds,
                    cx,
                )
                .into_any_element(),
            );
            let code_field = render_cloud_field_styled(
                CloudFieldSpec {
                    id: "mobile.sheet.sign_in.code_field",
                    which: SignInField::Code,
                    placeholder: strings.verification_code_placeholder,
                    focused: window_focused && focused_field == SignInField::Code,
                    line: LineText::from_field_state(
                        &state.cloud.code_field,
                        CLOUD_FIELD_TEXT_SIZE,
                        window_focused && focused_field == SignInField::Code,
                        false,
                    ),
                    scroll: state.cloud.code_field.scroll,
                    scroll_slot: |s| &mut s.cloud.code_field.scroll,
                },
                has_error,
                accepts_input,
                text_focus,
                palette,
                dir,
                a11y_bounds,
                window,
                cx,
            );
            let mut submit = action_button(
                "mobile.sheet.sign_in.submit_btn",
                strings.verify_code_submit,
                true,
                sign_in_busy,
                palette,
                a11y_bounds,
            );
            if accepts_input && !sign_in_busy {
                submit = submit.on_click(cx.listener(|this, _, _, cx| {
                    this.submit_sign_in_secret_action(cx);
                    cx.notify();
                }));
            }
            let cooldown = state.cloud.resend_cooldown_secs(now_ms as i64);
            let resend_disabled = sign_in_busy || cooldown.is_some();
            let resend_label = match cooldown {
                Some(secs) => strings.resend_wait_label(secs),
                None => strings.resend_code_action.to_string(),
            };
            let mut resend = action_button(
                "mobile.sheet.sign_in.resend_btn",
                &resend_label,
                false,
                resend_disabled,
                palette,
                a11y_bounds,
            );
            if accepts_input && !resend_disabled {
                resend = resend.on_click(cx.listener(|this, _, _, cx| {
                    let t = this.now_ms(cx) as i64;
                    if this.state.cloud.resend_cooldown_secs(t).is_none() {
                        this.resend_code_action(cx);
                    }
                    cx.notify();
                }));
            }
            right_items.push(code_field.into_any_element());
            if let Some(err) = &state.cloud.sign_in_error {
                right_items.push(error_banner(err, palette, dir).into_any_element());
            }
            if compact {
                right_items.push(
                    row_dir(dir)
                        .w_full()
                        .gap(px(6.0))
                        .child(submit.flex_1().min_w(px(44.0)))
                        .child(resend.flex_1().min_w(px(44.0)))
                        .into_any_element(),
                );
            } else {
                right_items.push(submit.into_any_element());
                right_items.push(resend.into_any_element());
            }
        }
        SignInStep::WaitingMagicLink { email, .. } => {
            left_items.push(
                email_banner(
                    &email,
                    accepts_input,
                    palette,
                    dir,
                    strings,
                    a11y_bounds,
                    cx,
                )
                .into_any_element(),
            );
            right_items.push(
                div()
                    .w_full()
                    .p(px(12.0))
                    .rounded(px(12.0))
                    .bg(palette.accent_soft)
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(strings.magic_link_sent_hint)
                    .into_any_element(),
            );
            let cooldown = state.cloud.resend_cooldown_secs(now_ms as i64);
            let resend_disabled = sign_in_busy || cooldown.is_some();
            let resend_label = match cooldown {
                Some(secs) => strings.resend_wait_label(secs),
                None => strings.resend_code_action.to_string(),
            };
            let mut resend = action_button(
                "mobile.sheet.sign_in.resend_btn",
                &resend_label,
                false,
                resend_disabled,
                palette,
                a11y_bounds,
            );
            if accepts_input && !resend_disabled {
                resend = resend.on_click(cx.listener(|this, _, _, cx| {
                    let t = this.now_ms(cx) as i64;
                    if this.state.cloud.resend_cooldown_secs(t).is_none() {
                        this.resend_magic_link_action(cx);
                    }
                    cx.notify();
                }));
            }
            if let Some(err) = &state.cloud.sign_in_error {
                right_items.push(error_banner(err, palette, dir).into_any_element());
            }
            right_items.push(resend.into_any_element());
        }
        SignInStep::SolvingCaptcha { email, .. } => {
            left_items.push(
                email_banner(
                    &email,
                    accepts_input,
                    palette,
                    dir,
                    strings,
                    a11y_bounds,
                    cx,
                )
                .into_any_element(),
            );
            right_items.push(
                div()
                    .w_full()
                    .p(px(10.0))
                    .rounded(px(10.0))
                    .bg(palette.bg_canvas)
                    .border_1()
                    .border_color(palette.border)
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .align_start_for(dir)
                    .child(strings.captcha_required_hint)
                    .into_any_element(),
            );
            let cap_field = render_cloud_field_styled(
                CloudFieldSpec {
                    id: "mobile.sheet.sign_in.captcha_field",
                    which: SignInField::Captcha,
                    placeholder: strings.captcha_placeholder,
                    focused: window_focused && focused_field == SignInField::Captcha,
                    line: LineText::from_field_state(
                        &state.cloud.captcha_field,
                        CLOUD_FIELD_TEXT_SIZE,
                        window_focused && focused_field == SignInField::Captcha,
                        false,
                    ),
                    scroll: state.cloud.captcha_field.scroll,
                    scroll_slot: |s| &mut s.cloud.captcha_field.scroll,
                },
                has_error,
                accepts_input,
                text_focus,
                palette,
                dir,
                a11y_bounds,
                window,
                cx,
            );
            let mut submit = action_button(
                "mobile.sheet.sign_in.submit_btn",
                strings.verify_code_submit,
                true,
                sign_in_busy,
                palette,
                a11y_bounds,
            );
            if accepts_input && !sign_in_busy {
                submit = submit.on_click(cx.listener(|this, _, _, cx| {
                    this.submit_captcha_action(cx);
                    cx.notify();
                }));
            }
            right_items.push(cap_field.into_any_element());
            if let Some(err) = &state.cloud.sign_in_error {
                right_items.push(error_banner(err, palette, dir).into_any_element());
            }
            right_items.push(submit.into_any_element());
        }
    }

    if compact {
        let mut left_col = div().flex_1().min_w(px(0.0)).flex().flex_col().gap(px(6.0));
        for item in left_items {
            left_col = left_col.child(item);
        }
        let mut right_col = div().flex_1().min_w(px(0.0)).flex().flex_col().gap(px(6.0));
        for item in right_items {
            right_col = right_col.child(item);
        }
        return row_dir(dir)
            .w_full()
            .gap(px(10.0))
            .items_start()
            .child(left_col)
            .child(right_col);
    }

    let mut root = div().w_full().flex().flex_col().gap(px(10.0));
    for item in left_items.into_iter().chain(right_items) {
        root = root.child(item);
    }
    root
}
