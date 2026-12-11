//! Desktop sync status and live presence.

use affine_client::{auth::AccountAccess, space_sync::Collaborator};
use affine_i18n::Key;
use ui::prelude::FluentBuilder as _;
use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled as _;

use super::view::{action_button, note};
use crate::{DesktopFlexExt, DesktopPalette, DesktopShellView};

pub(crate) fn recovery_banner(
    shell: &DesktopShellView,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> Option<AnyElement> {
    #[cfg(target_arch = "wasm32")]
    if shell.cloud.web_storage_failed {
        let message = Key::CollabSurfacesWebStorageSaveFailed.t(shell.state.locale());
        return Some(
            div()
                .id("desktop.shell.workspace_save_failed")
                .snapshot(
                    "desktop.shell.workspace_save_failed",
                    Some("desktop.workbench"),
                )
                .snapshot_text(message)
                .flex()
                .items_center()
                .h(px(40.0))
                .flex_shrink(0.0)
                .px(px(12.0))
                .bg(warning_color(shell, palette))
                .border_b_1()
                .border_color(palette.border)
                .child(note(message, palette))
                .into_any_element(),
        );
    }
    if let Some(message) = shell.cloud.workspace_error.as_deref() {
        return Some(
            div()
                .id("desktop.shell.workspace_open_failed")
                .snapshot(
                    "desktop.shell.workspace_open_failed",
                    Some("desktop.workbench"),
                )
                .snapshot_text(message)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .h(px(40.0))
                .flex_shrink(0.0)
                .px(px(12.0))
                .bg(warning_color(shell, palette))
                .border_b_1()
                .border_color(palette.border)
                .child(note(message, palette))
                .child(
                    action_button(
                        "desktop.shell.workspace_open_failed_dismiss",
                        Key::CollabSurfacesDismiss.t(shell.state.locale()),
                        palette,
                        false,
                        false,
                    )
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.cloud.workspace_error = None;
                        cx.notify();
                    })),
                )
                .into_any_element(),
        );
    }
    let active_shell_id = &shell.state.store.active_workspace().id;
    let binding = shell.cloud.active_cloud_binding(active_shell_id)?;
    if shell.cloud.access(&binding.scope) != AccountAccess::ReauthRequired
        || shell.cloud.active_access(active_shell_id)? != AccountAccess::ReauthRequired
    {
        return None;
    }
    let scope = binding.scope.clone();
    let lang = &shell.state.display_language;
    Some(
        div()
            .id("desktop.shell.session_expired")
            .snapshot("desktop.shell.session_expired", Some("desktop.workbench"))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .h(px(40.0))
            .flex_shrink(0.0)
            .px(px(12.0))
            .bg(warning_color(shell, palette))
            .border_b_1()
            .border_color(palette.border)
            .child(note(
                Key::CollabSurfacesSessionExpiredNotice.t(Locale::parse(lang)),
                palette,
            ))
            .child(
                action_button(
                    "desktop.shell.session_sign_in",
                    Key::ShellWorkbenchSignIn.t(Locale::parse(lang)),
                    palette,
                    false,
                    shell.cloud.busy,
                )
                .on_click(cx.listener(move |shell, _, _, cx| {
                    shell.open_cloud_sign_in(None, Some(scope.clone()), String::new(), cx);
                })),
            )
            .into_any_element(),
    )
}

fn warning_color(shell: &DesktopShellView, palette: DesktopPalette) -> ui::Hsla {
    crate::theme_tokens_for(shell.state.theme)
        .color("--affine-v2-layer-background-warning")
        .map_or(palette.bg_pill, crate::rgba_to_hsla)
}

pub(crate) fn collaborators(
    shell: &DesktopShellView,
    doc_id: Option<&str>,
    palette: DesktopPalette,
) -> Option<AnyElement> {
    let binding = shell.cloud.binding.as_ref()?;
    if binding.doc_id.as_deref() != doc_id || binding.collaborators.is_empty() {
        return None;
    }
    let mut group = div()
        .id("desktop.shell.collaborators")
        .snapshot("desktop.shell.collaborators", None)
        .flex()
        .items_center()
        .flex_shrink(0.0);
    for (index, user) in binding.collaborators.iter().take(3).enumerate() {
        group = group
            .child(avatar(user, palette).when(index > 0, |el| el.ms(px(-5.0), ui::Direction::Ltr)));
    }
    let extra = binding.collaborators.len().saturating_sub(3);
    if extra > 0 {
        group = group.child(
            div()
                .ms(px(4.0), ui::Direction::Ltr)
                .text_size(px(11.0))
                .text_color(palette.text_secondary)
                .child(format!("+{extra}")),
        );
    }
    Some(group.into_any_element())
}

fn avatar(user: &Collaborator, palette: DesktopPalette) -> ui::Div {
    const COLORS: [u32; 8] = [
        0x7049aa, 0x176b98, 0x14796e, 0x397235, 0x925623, 0xa44052, 0x85549d, 0x5b6980,
    ];
    let color = COLORS[(user.client_id % COLORS.len() as u64) as usize];
    let letter = user
        .payload
        .user
        .name
        .trim()
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".to_owned());
    div()
        .size(px(24.0))
        .rounded(px(12.0))
        .border_2()
        .border_color(palette.bg_canvas)
        .bg(ui::rgb(color))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui::white())
        .child(letter)
}
