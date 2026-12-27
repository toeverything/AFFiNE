//! Visual tokens, button primitives, dividers, and legal footer for the desktop sign-in modal.

use affine_i18n::Key;
use ui::{
    AlignItems, App, ClickEvent, Context, Div, ElementId, Entity, FocusHandle, FontWeight,
    HighlightStyle, InteractiveElement, InteractiveText, IntoElement, JustifyContent, MouseButton,
    ParentElement, SharedString, SnapshotId, Stateful, StatefulInteractiveElement, Styled,
    StyledText, TextAlign, UnderlineStyle, Window, div, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{
    ThemeMode,
    icons::{self, IconDef},
};

use super::input::{CloudTextInput, SignInInputTheme};
use super::view::MODAL_ID;
use crate::{DesktopPalette, DesktopShellView};

#[derive(Clone, Copy)]
pub(super) struct SignInTokens {
    pub panel_bg: ui::Hsla,
    pub logo_color: ui::Hsla,
    pub icon_primary: ui::Hsla,
    pub primary_bg: ui::Hsla,
    pub primary_fg: ui::Hsla,
    pub primary_border: ui::Hsla,
    pub signin_bg: ui::Hsla,
    pub signin_hover_bg: ui::Hsla,
    pub signin_border: ui::Hsla,
    pub divider: ui::Hsla,
    pub text_secondary_v2: ui::Hsla,
    pub label_color: ui::Hsla,
    pub link_color: ui::Hsla,
    pub v2_link: ui::Hsla,
    pub blue: ui::Hsla,
    pub error_color: ui::Hsla,
    pub input_placeholder: ui::Hsla,
}

fn blend_token_overlay(base: ui_tokens::Rgba, overlay: ui_tokens::Rgba) -> ui::Hsla {
    let alpha = f32::from(overlay.a) / 255.0;
    let mix = |b: u8, o: u8| {
        ((f32::from(b) * (1.0 - alpha)) + (f32::from(o) * alpha))
            .round()
            .clamp(0.0, 255.0) as u8
    };
    crate::rgba_to_hsla(ui_tokens::Rgba::new(
        mix(base.r, overlay.r),
        mix(base.g, overlay.g),
        mix(base.b, overlay.b),
        base.a,
    ))
}

impl SignInTokens {
    pub(super) fn for_theme(mode: ThemeMode) -> Self {
        let t = crate::theme_tokens_for(mode);
        let dark = mode == ThemeMode::Dark;
        let black_border =
            crate::theme_color(t, "--affine-v2-layer-insideBorder-blackBorder", t.border);
        let signin_base = t
            .color("--affine-v2-button-signinbutton-background")
            .unwrap_or(t.background_primary);
        let hover_overlay = t
            .color("--affine-v2-layer-background-hoverOverlay")
            .unwrap_or(t.hover);
        Self {
            panel_bg: crate::theme_color(
                t,
                "--affine-background-overlay-panel-color",
                t.background_overlay_panel,
            ),
            logo_color: crate::theme_color(t, "--affine-black", t.text_primary),
            icon_primary: crate::theme_color(t, "--affine-v2-icon-primary", t.icon),
            primary_bg: crate::theme_color(t, "--affine-v2-button-primary", t.primary),
            primary_fg: crate::theme_color(
                t,
                "--affine-v2-button-pureWhiteText",
                t.background_primary,
            ),
            primary_border: black_border,
            signin_bg: crate::rgba_to_hsla(signin_base),
            signin_hover_bg: blend_token_overlay(signin_base, hover_overlay),
            signin_border: if dark {
                crate::palette_for(mode).border_strong
            } else {
                black_border
            },
            divider: crate::theme_color(t, "--affine-v2-layer-insideBorder-border", t.border),
            text_secondary_v2: crate::theme_color(
                t,
                "--affine-v2-text-secondary",
                t.text_secondary,
            ),
            label_color: crate::theme_color(t, "--affine-text-secondary-color", t.text_secondary),
            link_color: crate::theme_color(t, "--affine-link-color", t.link),
            v2_link: crate::theme_color(t, "--affine-v2-text-link", t.link),
            blue: crate::theme_color(t, "--affine-blue", t.primary),
            error_color: crate::theme_color(
                t,
                "--affine-v2-input-border-error",
                ui_tokens::Rgba::new(237, 63, 63, 255),
            ),
            input_placeholder: crate::theme_color(t, "--affine-v2-text-placeholder", t.placeholder),
        }
    }

    pub(super) fn input_theme(self) -> SignInInputTheme {
        SignInInputTheme {
            bg: self.signin_bg,
            border_idle: self.signin_border,
            border_error: self.error_color,
            placeholder: self.input_placeholder,
        }
    }
}

pub(super) enum SignInButton {
    Primary,
    Apple,
    EmailContinue,
    Link,
    LinkBlue,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn sign_in_button_view(
    id: impl Into<ElementId>,
    snapshot: SnapshotId,
    label: impl Into<SharedString>,
    icon: Option<IconDef>,
    style: SignInButton,
    disabled: bool,
    palette: DesktopPalette,
    tokens: SignInTokens,
) -> Stateful<Div> {
    let label = label.into();
    let primary = matches!(style, SignInButton::Primary);
    let link = matches!(style, SignInButton::Link | SignInButton::LinkBlue);
    let (bg, border, fg, hover_bg) = match style {
        SignInButton::Primary => (
            tokens.primary_bg,
            tokens.primary_border,
            tokens.primary_fg,
            tokens.primary_bg,
        ),
        SignInButton::Apple | SignInButton::EmailContinue => (
            tokens.signin_bg,
            tokens.signin_border,
            palette.text_primary,
            tokens.signin_hover_bg,
        ),
        SignInButton::Link => (
            palette.bg_elevated.alpha(0.0),
            palette.bg_elevated.alpha(0.0),
            tokens.link_color,
            palette.hover_overlay,
        ),
        SignInButton::LinkBlue => (
            palette.bg_elevated.alpha(0.0),
            palette.bg_elevated.alpha(0.0),
            tokens.v2_link,
            palette.hover_overlay,
        ),
    };
    let icon_size = if link { 16.0 } else { 24.0 };
    div()
        .id(id)
        .snapshot(snapshot, Some(ui::snap_id!("{MODAL_ID}")))
        .snapshot_text(label.clone())
        .when(!link, |button| button.w_full())
        .min_h(px(if link { 26.0 } else { 40.0 }))
        .px(px(if link { 6.0 } else { 18.0 }))
        .py(px(if link { 3.0 } else { 8.0 }))
        .rounded(px(if link { 6.0 } else { 8.0 }))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(px(if link { 12.0 } else { 15.0 }))
        .font_weight(if link {
            FontWeight::MEDIUM
        } else {
            FontWeight::SEMIBOLD
        })
        .flex()
        .items_center()
        .justify_center()
        .gap(px(if link { 4.0 } else { 6.0 }))
        .when(disabled, |button| button.opacity(0.5))
        .when(!disabled, |button| {
            button
                .tab_index(0)
                .cursor_pointer()
                .hover(move |s| {
                    if primary {
                        s.opacity(0.92)
                    } else {
                        s.bg(hover_bg)
                    }
                })
                .focus_visible(move |s| {
                    s.border_color(if primary {
                        palette.text_primary
                    } else {
                        palette.accent
                    })
                })
        })
        .children(icon.map(|icon| {
            svg()
                .data(icon.svg.as_bytes())
                .size(px(icon_size))
                .flex_shrink(0.0)
                .text_color(fg)
        }))
        .child(label)
}

#[derive(Clone, Copy)]
pub(super) struct SignInCtx<'a> {
    pub shell: &'a Entity<DesktopShellView>,
    pub palette: DesktopPalette,
    pub tokens: SignInTokens,
}

impl<'a> SignInCtx<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn action(
        self,
        id: impl Into<ElementId>,
        snapshot: SnapshotId,
        label: impl Into<SharedString>,
        icon: Option<IconDef>,
        style: SignInButton,
        disabled: bool,
        activate: impl Fn(&mut DesktopShellView, &mut Context<DesktopShellView>) + 'static,
    ) -> Stateful<Div> {
        sign_in_control(
            self.shell,
            self.palette,
            self.tokens,
            id,
            snapshot,
            label,
            icon,
            style,
            disabled,
            activate,
        )
    }

    pub(super) fn link(
        self,
        id: impl Into<ElementId>,
        snapshot: SnapshotId,
        label: impl Into<SharedString>,
        icon: Option<IconDef>,
        disabled: bool,
        activate: impl Fn(&mut DesktopShellView, &mut Context<DesktopShellView>) + 'static,
    ) -> Stateful<Div> {
        self.action(
            id,
            snapshot,
            label,
            icon,
            SignInButton::Link,
            disabled,
            activate,
        )
    }

    pub(super) fn link_blue(
        self,
        id: impl Into<ElementId>,
        snapshot: SnapshotId,
        label: impl Into<SharedString>,
        icon: Option<IconDef>,
        disabled: bool,
        activate: impl Fn(&mut DesktopShellView, &mut Context<DesktopShellView>) + 'static,
    ) -> Stateful<Div> {
        self.action(
            id,
            snapshot,
            label,
            icon,
            SignInButton::LinkBlue,
            disabled,
            activate,
        )
    }

    pub(super) fn button(
        self,
        id: impl Into<ElementId>,
        snapshot: SnapshotId,
        label: impl Into<SharedString>,
        icon: Option<IconDef>,
        style: SignInButton,
        disabled: bool,
    ) -> Stateful<Div> {
        sign_in_button_view(
            id,
            snapshot,
            label,
            icon,
            style,
            disabled,
            self.palette,
            self.tokens,
        )
    }

    pub(super) fn error(self, error: String) -> Div {
        div()
            .snapshot(
                ui::snap_id!("desktop.shell.cloud_error"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .snapshot_text(error.clone())
            .text_size(px(12.0))
            .line_height(px(20.0))
            .text_color(self.tokens.error_color)
            .child(error)
    }

    pub(super) fn password_toggle(
        self,
        input: Entity<CloudTextInput>,
        visible: bool,
        disabled: bool,
    ) -> Stateful<Div> {
        let label = if visible {
            "Hide password"
        } else {
            "Show password"
        };
        let icon = if visible {
            icons::INVISIBLE
        } else {
            icons::VIEW
        };
        let palette = self.palette;
        let shell = self.shell.downgrade();
        let field = input.clone();
        div()
            .id("desktop.shell.cloud_password_visibility")
            .snapshot(
                ui::snap_id!("desktop.shell.cloud_password_visibility"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .snapshot_text(label)
            .size(px(40.0))
            .flex_shrink(0.0)
            .rounded(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .data(icon.svg.as_bytes())
                    .size(px(18.0))
                    .text_color(palette.text_primary),
            )
            .when(!disabled, |button| {
                button
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(move |style| style.bg(palette.hover_color))
                    .focus_visible(move |style| style.border_1().border_color(palette.accent))
                    .capture_any_mouse_down(move |event, window, app| {
                        if event.button == MouseButton::Left
                            && field.read(app).focus().is_focused(window)
                        {
                            window.prevent_default();
                        }
                    })
                    .on_click(move |_, _, app| {
                        input.update(app, |input, cx| {
                            input.toggle_password_visibility();
                            cx.notify();
                        });
                        let _ = shell.update(app, |_, cx| cx.notify());
                    })
            })
    }
}

pub(super) fn form_stack() -> Div {
    div().flex().flex_col().flex_shrink(0.0).gap(px(8.0))
}

pub(super) fn sign_in_logo(tokens: SignInTokens) -> impl IntoElement + use<> {
    svg()
        .data(icons::LOGO_1.svg.as_bytes())
        .size(px(24.0))
        .text_color(tokens.logo_color)
}

/// Optional GPUI global observer invoked when sign-in links open an external URL.
pub struct ExternalUrlObserver(pub Box<dyn Fn(&str)>);

impl ui::Global for ExternalUrlObserver {}

fn open_legal_url(url: &str, app: &mut App) {
    if app.has_global::<ExternalUrlObserver>() {
        (app.global::<ExternalUrlObserver>().0)(url);
    }
    app.open_url(url);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn sign_in_control(
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    tokens: SignInTokens,
    id: impl Into<ElementId>,
    snapshot: SnapshotId,
    label: impl Into<SharedString>,
    icon: Option<IconDef>,
    style: SignInButton,
    disabled: bool,
    activate: impl Fn(&mut DesktopShellView, &mut Context<DesktopShellView>) + 'static,
) -> Stateful<Div> {
    let shell = shell.downgrade();
    sign_in_button_view(id, snapshot, label, icon, style, disabled, palette, tokens).when(
        !disabled,
        |button| {
            button.on_click(move |_, _, app| {
                let _ = shell.update(app, |shell, cx| activate(shell, cx));
            })
        },
    )
}

pub(super) fn or_divider(snapshot: SnapshotId, tokens: SignInTokens) -> Div {
    let line = || div().h(px(1.0)).flex_1().bg(tokens.divider);
    let mut row = div().flex();
    row.style().align_items = Some(AlignItems::Center);
    row.h(px(20.0))
        .gap(px(12.0))
        .snapshot(snapshot, Some(ui::snap_id!("{MODAL_ID}")))
        .snapshot_text("or")
        .child(line())
        .child(
            div()
                .text_size(px(12.0))
                .text_color(tokens.text_secondary_v2)
                .child("or"),
        )
        .child(line())
}

pub(super) fn legal_links_view(
    locale: Locale,
    tokens: SignInTokens,
    window: &mut Window,
    app: &mut App,
) -> impl IntoElement + use<> {
    let parsed = crate::locale_format::parse_legal_message(Key::CloudSignInLegalMessage.t(locale));
    let full_text = format!(
        "{}{}{}{}{}",
        parsed.prefix, parsed.terms, parsed.middle, parsed.privacy, parsed.suffix
    );
    let terms_start = parsed.prefix.len();
    let terms_end = terms_start + parsed.terms.len();
    let privacy_start = terms_end + parsed.middle.len();
    let privacy_end = privacy_start + parsed.privacy.len();
    let terms_focus = window
        .use_keyed_state("desktop.shell.cloud_terms.focus", app, |_, cx| {
            cx.focus_handle().tab_stop(true).tab_index(0)
        })
        .read(app)
        .clone();
    let privacy_focus = window
        .use_keyed_state("desktop.shell.cloud_privacy.focus", app, |_, cx| {
            cx.focus_handle().tab_stop(true).tab_index(0)
        })
        .read(app)
        .clone();
    let terms_focused = terms_focus.is_focused(window);
    let privacy_focused = privacy_focus.is_focused(window);
    let link_highlight = HighlightStyle {
        color: Some(tokens.link_color),
        ..HighlightStyle::default()
    };
    let focus_highlight = HighlightStyle {
        color: Some(tokens.link_color),
        underline: Some(UnderlineStyle {
            thickness: px(1.5),
            color: Some(tokens.primary_bg),
            wavy: false,
        }),
        background_color: Some(tokens.primary_bg.opacity(0.12)),
        ..HighlightStyle::default()
    };
    let styled = StyledText::new(full_text.clone()).with_highlights([
        (
            terms_start..terms_end,
            if terms_focused {
                focus_highlight
            } else {
                link_highlight
            },
        ),
        (
            privacy_start..privacy_end,
            if privacy_focused {
                focus_highlight
            } else {
                link_highlight
            },
        ),
    ]);
    let interactive_text = InteractiveText::new("desktop.shell.cloud_legal_text", styled).on_click(
        vec![terms_start..terms_end, privacy_start..privacy_end],
        |index, _, app| {
            let url = if index == 0 {
                "https://affine.pro/terms"
            } else {
                "https://affine.pro/privacy"
            };
            open_legal_url(url, app);
            app.stop_propagation();
        },
    );
    let hidden_a11y_link = |id: &'static str,
                            snapshot: SnapshotId,
                            text: &'static str,
                            url: &'static str,
                            focus: FocusHandle,
                            focused: bool| {
        div()
            .id(id)
            .snapshot(snapshot, Some(ui::snap_id!("{MODAL_ID}")))
            .snapshot_text(text)
            .snapshot_focused(focused)
            .track_focus(&focus)
            .min_w(px(24.0))
            .min_h(px(24.0))
            .tab_index(0)
            .on_click(move |event, _, app| {
                if matches!(event, ClickEvent::Keyboard(_)) {
                    open_legal_url(url, app);
                }
            })
    };
    let mut row = div()
        .absolute()
        .bottom(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .flex();
    row.style().justify_content = Some(JustifyContent::SpaceBetween);
    div()
        .relative()
        .w_full()
        .snapshot(
            ui::snap_id!("desktop.shell.cloud_legal_text"),
            Some(ui::snap_id!("{MODAL_ID}")),
        )
        .snapshot_text(full_text)
        .text_align(TextAlign::Center)
        .text_size(px(12.0))
        .line_height(px(20.0))
        .text_color(tokens.label_color)
        .child(
            row.child(hidden_a11y_link(
                "desktop.shell.cloud_terms",
                ui::snap_id!("desktop.shell.cloud_terms"),
                parsed.terms,
                "https://affine.pro/terms",
                terms_focus,
                terms_focused,
            ))
            .child(hidden_a11y_link(
                "desktop.shell.cloud_privacy",
                ui::snap_id!("desktop.shell.cloud_privacy"),
                parsed.privacy,
                "https://affine.pro/privacy",
                privacy_focus,
                privacy_focused,
            )),
        )
        .child(interactive_text)
}
