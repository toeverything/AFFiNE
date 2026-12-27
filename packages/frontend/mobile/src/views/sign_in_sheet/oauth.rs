//! Dynamic server-driven OAuth provider resolution and brand-icon button rendering for
//! `SignInSheet`.

use affine_i18n::Key;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_tokens::{IconDef, icons};

use crate::{
    Locale,
    state::{CloudShellState, MobileOAuthProvider},
};

use super::{A11yBoundsMap, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir};

pub(crate) const fn oauth_a11y_id(provider: MobileOAuthProvider) -> &'static str {
    match provider {
        MobileOAuthProvider::Google => "mobile.sheet.sign_in.oauth.google",
        MobileOAuthProvider::GitHub => "mobile.sheet.sign_in.oauth.github",
        MobileOAuthProvider::Apple => "mobile.sheet.sign_in.oauth.apple",
        MobileOAuthProvider::Oidc => "mobile.sheet.sign_in.oauth.oidc",
    }
}

pub(crate) const fn oauth_provider_icon(provider: MobileOAuthProvider) -> IconDef {
    match provider {
        MobileOAuthProvider::Google => icons::GOOGLE,
        MobileOAuthProvider::GitHub => icons::GITHUB,
        MobileOAuthProvider::Apple => icons::APPLE,
        MobileOAuthProvider::Oidc => icons::LOCK,
    }
}

pub(crate) fn resolve_oauth_providers(
    entry: Option<&affine_client::ServerEntry>,
) -> Vec<MobileOAuthProvider> {
    CloudShellState::oauth_providers_for_entry(entry)
}

/// Renders the server-configured OAuth provider buttons and the trailing `"or"` divider.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_oauth_section(
    providers: &[MobileOAuthProvider],
    compact: bool,
    full_width_stack: bool,
    accepts_input: bool,
    disabled: bool,
    locale: Locale,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> Vec<ui::AnyElement> {
    if providers.is_empty() {
        return Vec::new();
    }

    let mut out: Vec<ui::AnyElement> = Vec::new();
    let mut buttons = Vec::with_capacity(providers.len());

    for &provider in providers {
        let id = oauth_a11y_id(provider);
        let icon = oauth_provider_icon(provider);
        let label = if full_width_stack {
            affine_i18n::mobile_auth_continue_with_provider(locale, &provider.label())
        } else {
            provider.label().to_string()
        };
        let fg = if disabled {
            palette.text_muted
        } else {
            palette.text_primary
        };
        let bg = if disabled {
            palette.bg_pill
        } else {
            palette.bg_canvas
        };
        let mut btn = row_dir(dir)
            .id(id)
            .snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
            .relative()
            .min_w(px(44.0))
            .h(px(44.0))
            .flex_shrink(0.0)
            .px(px(if full_width_stack { 14.0 } else { 8.0 }))
            .gap(px(if full_width_stack { 10.0 } else { 6.0 }))
            .rounded(px(12.0))
            .bg(bg)
            .border_1()
            .border_color(palette.border)
            .justify_center()
            .overflow_hidden()
            .child(a11y_bounds_probe(id, a11y_bounds.clone()))
            .child(
                svg()
                    .data(icon.svg.as_bytes())
                    .w(px(if full_width_stack { 18.0 } else { 15.0 }))
                    .h(px(if full_width_stack { 18.0 } else { 15.0 }))
                    .flex_shrink(0.0)
                    .text_color(fg),
            )
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(if full_width_stack { 14.0 } else { 13.0 }))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(label),
            );
        if full_width_stack {
            btn = btn.w_full();
        } else {
            btn = btn.flex_1();
        }
        if accepts_input && !disabled {
            btn = btn.on_click(cx.listener(move |this, _, _, cx| {
                this.trigger_oauth_sign_in(provider, cx);
                cx.notify();
            }));
        }
        buttons.push(btn);
    }

    if compact {
        let mut row = row_dir(dir).w_full().gap(px(6.0));
        for btn in buttons {
            row = row.child(btn);
        }
        out.push(row.into_any_element());
    } else if full_width_stack {
        let mut stack = div().w_full().flex().flex_col().gap(px(8.0));
        for btn in buttons {
            stack = stack.child(btn);
        }
        out.push(stack.into_any_element());
    } else {
        let mut iter = buttons.into_iter();
        while let Some(first) = iter.next() {
            if let Some(second) = iter.next() {
                out.push(
                    row_dir(dir)
                        .w_full()
                        .gap(px(8.0))
                        .child(first)
                        .child(second)
                        .into_any_element(),
                );
            } else {
                out.push(first.w_full().into_any_element());
            }
        }
    }

    let divider = row_dir(dir)
        .w_full()
        .gap(px(10.0))
        .py(px(2.0))
        .child(div().flex_1().h(px(1.0)).bg(palette.border))
        .child(
            div()
                .flex_shrink(0.0)
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child(Key::MobileAuthOrDivider.t(locale)),
        )
        .child(div().flex_1().h(px(1.0)).bg(palette.border));
    out.push(divider.into_any_element());

    out
}

#[cfg(test)]
mod tests {
    use affine_client::{OAuthProvider, ServerEntry};

    use super::*;

    fn entry_with_providers(oauth_providers: Option<Vec<OAuthProvider>>) -> ServerEntry {
        ServerEntry {
            id: "s1".to_string(),
            base_url: "https://cloud.example.com".to_string(),
            is_self_hosted: true,
            built_in: false,
            capabilities: None,
            captcha_required: None,
            oauth_providers,
            config: None,
        }
    }

    #[test]
    fn resolves_dynamic_oauth_providers_from_server_config() {
        let custom = entry_with_providers(Some(vec![OAuthProvider::GitHub, OAuthProvider::Oidc]));
        assert_eq!(
            resolve_oauth_providers(Some(&custom)),
            vec![MobileOAuthProvider::GitHub, MobileOAuthProvider::Oidc]
        );

        let empty = entry_with_providers(Some(Vec::new()));
        assert!(resolve_oauth_providers(Some(&empty)).is_empty());

        let unprobed = entry_with_providers(None);
        assert_eq!(
            resolve_oauth_providers(Some(&unprobed)),
            MobileOAuthProvider::ALL.to_vec()
        );
    }
}
