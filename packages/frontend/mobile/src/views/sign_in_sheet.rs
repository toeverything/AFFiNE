//! Bottom sheets for cloud authentication (`SignInSheet`) and native self-hosted server addition
//! (`AddServerSheet`), sharing the single `MobileShellView` text-input & IME pipeline.

use affine_client::{DEFAULT_CLOUD_SERVER_ID, SignInStep};
use ui::{
    Context, Direction, ElementInputHandler, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, Window, canvas, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    state::{CLOUD_FIELD_TEXT_SIZE, FieldScroll, MobileAppState, MobileOAuthProvider, SignInField},
    strings::MobileStrings,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    field_text::{FieldText, LineText, field_text},
    row_dir,
};

pub(super) struct CloudFieldSpec<'a> {
    pub id: &'static str,
    pub which: SignInField,
    pub placeholder: &'static str,
    pub focused: bool,
    pub line: LineText<'a>,
    pub scroll: FieldScroll,
    pub scroll_slot: fn(&mut MobileAppState) -> &mut FieldScroll,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_cloud_field(
    spec: CloudFieldSpec<'_>,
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
        .border_color(if focused {
            palette.accent
        } else {
            palette.border
        })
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

pub(super) fn action_button(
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
pub(super) fn render_sign_in_content(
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
    let mut left_items: Vec<ui::AnyElement> = Vec::new();
    let mut right_items: Vec<ui::AnyElement> = Vec::new();

    // Server selector card (official cloud + native self-hosted endpoints per F3)
    let mut server_list = div()
        .w_full()
        .rounded(px(12.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();

    let servers = state.cloud.registry.list();
    for (idx, entry) in servers.iter().enumerate() {
        let selected = entry.id == state.cloud.selected_server_id;
        let server_id = entry.id.clone();
        let row_id = format!("mobile.sheet.sign_in.server.{}", entry.id);
        let label = if entry.id == DEFAULT_CLOUD_SERVER_ID || !entry.is_self_hosted {
            strings.official_cloud_name.to_string()
        } else {
            entry
                .base_url
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .to_string()
        };
        let mut row = row_dir(dir)
            .id(row_id.clone())
            .snapshot(row_id.clone(), Some("mobile.sheet.panel"))
            .relative()
            .w_full()
            .h(px(44.0))
            .flex_shrink(0.0)
            .ps(px(12.0), dir)
            .pe(px(12.0), dir)
            .justify_between()
            .gap(px(8.0))
            .overflow_hidden()
            .child(a11y_bounds_probe(row_id, a11y_bounds.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(label),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.accent)
                    .child(if selected { "✓" } else { "" }),
            );
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        if accepts_input {
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                this.state.cloud.select_server(&server_id);
                this.state.cloud.ensure_sign_in_flow();
                cx.notify();
            }));
        }
        server_list = server_list.child(row);
    }

    if state.cloud.can_add_self_hosted() {
        let mut add_row = row_dir(dir)
            .id("mobile.sheet.sign_in.add_server_btn")
            .snapshot(
                "mobile.sheet.sign_in.add_server_btn",
                Some("mobile.sheet.panel"),
            )
            .relative()
            .w_full()
            .h(px(44.0))
            .flex_shrink(0.0)
            .ps(px(12.0), dir)
            .pe(px(12.0), dir)
            .gap(px(8.0))
            .border_t(px(1.0))
            .border_color(palette.border)
            .overflow_hidden()
            .child(a11y_bounds_probe(
                "mobile.sheet.sign_in.add_server_btn",
                a11y_bounds.clone(),
            ))
            .child(
                svg()
                    .data(icons::PLUS.svg.as_bytes())
                    .w(px(14.0))
                    .h(px(14.0))
                    .text_color(palette.accent),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(13.0))
                    .text_color(palette.accent)
                    .align_start_for(dir)
                    .child(strings.add_self_hosted_server),
            );
        if accepts_input {
            add_row = add_row.on_click(cx.listener(|this, _, window, cx| {
                let t = this.now_ms(cx);
                if this
                    .state
                    .open_add_server_sheet(Some("mobile.sheet.sign_in.add_server_btn"), t)
                {
                    window.focus(&this.search_focus, cx);
                }
                cx.notify();
            }));
        }
        server_list = server_list.child(add_row);
    }
    left_items.push(server_list.into_any_element());

    let step = state
        .cloud
        .sign_in_flow
        .as_ref()
        .map_or(SignInStep::Idle, |f| f.step().clone());
    let focused_field = state.cloud.sign_in_focused_field;

    match step {
        SignInStep::Idle | SignInStep::WaitingOAuth { .. } | SignInStep::Authenticated => {
            // Top OAuth shortcut pills (`Google` / `GitHub` / `Apple` / `OIDC`): 4-across in
            // compact landscape, 2x2 grid in portrait.
            let mut pills = Vec::new();
            for provider in MobileOAuthProvider::ALL.iter().copied() {
                let id = oauth_a11y_id(provider);
                let mut pill = div()
                    .id(id)
                    .snapshot(id, Some("mobile.sheet.panel"))
                    .relative()
                    .flex_1()
                    .min_w(px(44.0))
                    .h(px(44.0))
                    .px(px(6.0))
                    .rounded(px(12.0))
                    .bg(palette.bg_canvas)
                    .border_1()
                    .border_color(palette.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(a11y_bounds_probe(id, a11y_bounds.clone()))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(palette.text_primary)
                            .child(provider.label()),
                    );
                if accepts_input {
                    pill = pill.on_click(cx.listener(move |this, _, _, cx| {
                        this.trigger_oauth_sign_in(provider, cx);
                        cx.notify();
                    }));
                }
                pills.push(pill);
            }
            if compact {
                let mut row = row_dir(dir).w_full().gap(px(4.0));
                for pill in pills {
                    row = row.child(pill);
                }
                right_items.push(row.into_any_element());
            } else {
                let mut iter = pills.into_iter();
                if let (Some(p0), Some(p1), Some(p2), Some(p3)) =
                    (iter.next(), iter.next(), iter.next(), iter.next())
                {
                    right_items.push(
                        row_dir(dir)
                            .w_full()
                            .gap(px(8.0))
                            .child(p0)
                            .child(p1)
                            .into_any_element(),
                    );
                    right_items.push(
                        row_dir(dir)
                            .w_full()
                            .gap(px(8.0))
                            .child(p2)
                            .child(p3)
                            .into_any_element(),
                    );
                } else {
                    for pill in iter {
                        right_items.push(pill.into_any_element());
                    }
                }
            }

            let email_field = render_cloud_field(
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
                false,
                palette,
                a11y_bounds,
            );
            if accepts_input {
                cont_btn = cont_btn.on_click(cx.listener(|this, _, _, cx| {
                    this.submit_email_action(cx);
                    cx.notify();
                }));
            }
            right_items.push(email_field.into_any_element());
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
            let pw_field = render_cloud_field(
                CloudFieldSpec {
                    id: "mobile.sheet.sign_in.password_field",
                    which: SignInField::Password,
                    placeholder: strings.password_placeholder,
                    focused: window_focused && focused_field == SignInField::Password,
                    line: LineText::from_field_state(
                        &state.cloud.password_field,
                        CLOUD_FIELD_TEXT_SIZE,
                        window_focused && focused_field == SignInField::Password,
                        true,
                    ),
                    scroll: state.cloud.password_field.scroll,
                    scroll_slot: |s| &mut s.cloud.password_field.scroll,
                },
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
                strings.sign_in_submit,
                true,
                false,
                palette,
                a11y_bounds,
            );
            if accepts_input {
                submit = submit.on_click(cx.listener(|this, _, _, cx| {
                    this.submit_sign_in_secret_action(cx);
                    cx.notify();
                }));
            }
            right_items.push(pw_field.into_any_element());
            right_items.push(submit.into_any_element());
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
            let code_field = render_cloud_field(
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
                false,
                palette,
                a11y_bounds,
            );
            if accepts_input {
                submit = submit.on_click(cx.listener(|this, _, _, cx| {
                    this.submit_sign_in_secret_action(cx);
                    cx.notify();
                }));
            }
            let cooldown = state.cloud.resend_cooldown_secs(now_ms as i64);
            let resend_label = match cooldown {
                Some(secs) => strings.resend_wait_label(secs),
                None => strings.resend_code_action.to_string(),
            };
            let mut resend = action_button(
                "mobile.sheet.sign_in.resend_btn",
                &resend_label,
                false,
                cooldown.is_some(),
                palette,
                a11y_bounds,
            );
            if accepts_input && cooldown.is_none() {
                resend = resend.on_click(cx.listener(|this, _, _, cx| {
                    this.resend_code_action(cx);
                    cx.notify();
                }));
            }
            right_items.push(code_field.into_any_element());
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
            let resend_label = match cooldown {
                Some(secs) => strings.resend_wait_label(secs),
                None => strings.resend_code_action.to_string(),
            };
            let mut resend = action_button(
                "mobile.sheet.sign_in.resend_btn",
                &resend_label,
                false,
                cooldown.is_some(),
                palette,
                a11y_bounds,
            );
            if accepts_input && cooldown.is_none() {
                resend = resend.on_click(cx.listener(|this, _, _, cx| {
                    this.resend_magic_link_action(cx);
                    cx.notify();
                }));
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
            let cap_field = render_cloud_field(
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
                false,
                palette,
                a11y_bounds,
            );
            if accepts_input {
                submit = submit.on_click(cx.listener(|this, _, _, cx| {
                    this.submit_captcha_action(cx);
                    cx.notify();
                }));
            }
            right_items.push(cap_field.into_any_element());
            right_items.push(submit.into_any_element());
        }
    }

    if let Some(err) = &state.cloud.sign_in_error {
        right_items.push(
            div()
                .w_full()
                .p(px(10.0))
                .rounded(px(10.0))
                .bg(palette.danger_soft)
                .text_size(px(12.0))
                .text_color(palette.danger)
                .align_start_for(dir)
                .child(err.clone())
                .into_any_element(),
        );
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

fn email_banner(
    email: &str,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut change_btn = div()
        .id("mobile.sheet.sign_in.change_email_btn")
        .snapshot(
            "mobile.sheet.sign_in.change_email_btn",
            Some("mobile.sheet.panel"),
        )
        .relative()
        .h(px(44.0))
        .min_w(px(64.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink(0.0)
        .text_size(px(12.0))
        .text_color(palette.accent)
        .child(a11y_bounds_probe(
            "mobile.sheet.sign_in.change_email_btn",
            a11y_bounds.clone(),
        ))
        .child(strings.use_another_email);
    if accepts_input {
        change_btn = change_btn.on_click(cx.listener(|this, _, _, cx| {
            this.state.cloud.bump_cloud_generation();
            if let Some(flow) = this.state.cloud.sign_in_flow.as_mut() {
                flow.cancel();
            }
            this.state.cloud.sign_in_error = None;
            this.state.cloud.sign_in_focused_field = SignInField::Email;
            cx.notify();
        }));
    }

    row_dir(dir)
        .w_full()
        .h(px(46.0))
        .flex_shrink(0.0)
        .ps(px(12.0), dir)
        .pe(px(4.0), dir)
        .rounded(px(12.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .justify_between()
        .gap(px(8.0))
        .overflow_hidden()
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(13.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(email.to_string()),
        )
        .child(change_btn)
}

pub(crate) const fn oauth_a11y_id(provider: MobileOAuthProvider) -> &'static str {
    match provider {
        MobileOAuthProvider::Google => "mobile.sheet.sign_in.oauth.google",
        MobileOAuthProvider::GitHub => "mobile.sheet.sign_in.oauth.github",
        MobileOAuthProvider::Apple => "mobile.sheet.sign_in.oauth.apple",
        MobileOAuthProvider::Oidc => "mobile.sheet.sign_in.oauth.oidc",
    }
}
