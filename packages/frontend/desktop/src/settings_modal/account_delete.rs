//! Account deletion: the danger row of the `Account` page and its confirmation, which asks for
//! the full account email, explains the team workspace refusal, and confirms the deletion.

use std::{cell::Cell, rc::Rc};

use affine_client::auth::AccountAccess;
use affine_i18n::Key;
use affine_store::AccountScope;
use ui::{
    App, Div, Entity, FocusHandle, FontWeight, InteractiveElement, KeyDownEvent, MouseButton,
    ParentElement, Stateful, StatefulInteractiveElement, Styled, WeakEntity, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, description_text, focus_stop, push_focus_stop, section},
    notifications_page::{error_line, settings_error_text},
    text_input::keyed_input,
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    cloud::DeleteAccountError,
    confirm_modal::{ConfirmFocus, float_confirm},
    rgba_to_hsla, theme_shadow, theme_tokens_for,
    workbench::DesktopShellView,
};

const ROW_ID: &str = "desktop.settings.account.delete";
const DIALOG_ID: &str = "desktop.settings.account.delete_confirm";
const INPUT_ID: &str = "desktop.settings.account.delete_confirm.input";
const CLOSE_ID: &str = "desktop.settings.account.delete_confirm.close";
const CANCEL_ID: &str = "desktop.settings.account.delete_confirm.cancel";
const CONFIRM_ID: &str = "desktop.settings.account.delete_confirm.confirm";
const FOOTER_ID: &str = "desktop.settings.account.delete_confirm.footer";

pub(super) struct DeleteAccountPrompt {
    pub(super) target: Option<AccountScope>,
    generation: u64,
    needs_focus: Cell<bool>,
    focus: FocusHandle,
    buttons: ConfirmFocus,
    opener: Option<FocusHandle>,
}

impl DeleteAccountPrompt {
    pub(super) fn keyed(window: &mut Window, app: &mut App) -> Entity<Self> {
        window.use_keyed_state("desktop.settings.account.delete.prompt", app, |_, cx| {
            Self {
                target: None,
                generation: 0,
                needs_focus: Cell::new(false),
                focus: cx.focus_handle(),
                buttons: ConfirmFocus::new(cx),
                opener: None,
            }
        })
    }

    pub(super) fn is_open(prompt: &Entity<Self>, app: &App) -> bool {
        prompt.read(app).target.is_some()
    }

    fn open(
        prompt: &Entity<Self>,
        shell: &WeakEntity<DesktopShellView>,
        target: AccountScope,
        opener: FocusHandle,
        app: &mut App,
    ) {
        let _ = shell.update(app, |view, cx| view.reset_account_deletion(&target, cx));
        prompt.update(app, |state, cx| {
            state.target = Some(target);
            state.generation = state.generation.wrapping_add(1);
            state.needs_focus.set(true);
            state.opener = Some(opener);
            cx.notify();
        });
    }

    /// Closes the confirmation, unless its deletion request is still out.
    pub(super) fn close(
        prompt: &Entity<Self>,
        shell: &WeakEntity<DesktopShellView>,
        window: &mut Window,
        app: &mut App,
    ) {
        let deleting = prompt.read(app).target.as_ref().is_some_and(|scope| {
            shell.upgrade().is_some_and(|shell| {
                shell
                    .read(app)
                    .cloud
                    .settings
                    .accounts
                    .get(scope)
                    .is_some_and(|entry| entry.deleting)
            })
        });
        if deleting {
            return;
        }
        let (target, opener) = prompt.update(app, |state, cx| {
            state.needs_focus.set(false);
            cx.notify();
            (state.target.take(), state.opener.take())
        });
        if let Some(scope) = target {
            let _ = shell.update(app, |view, cx| view.reset_account_deletion(&scope, cx));
        }
        if let Some(handle) = opener {
            window.focus(&handle, app);
        }
    }
}

/// The email of `scope` that the confirmation asks for, as the server last reported it.
/// `None` until the sign-in facts or the profile carry one.
pub(super) fn account_email(shell: &DesktopShellView, scope: &AccountScope) -> Option<String> {
    let sign_in = shell
        .cloud
        .settings
        .accounts
        .get(scope)
        .and_then(|entry| entry.sign_in.as_ref())
        .map(|meta| meta.email.clone());
    let profile = || {
        shell
            .cloud
            .accounts
            .get(scope)
            .and_then(|account| account.profile.as_ref())
            .and_then(|profile| profile.email.clone())
    };
    sign_in
        .filter(|email| !email.is_empty())
        .or_else(|| profile().filter(|email| !email.is_empty()))
}

/// The name of the server of `scope` in the deletion copy.
fn server_name(shell: &DesktopShellView, scope: &AccountScope) -> String {
    let origin = scope.origin.to_string();
    let built_in = shell
        .cloud
        .servers
        .iter()
        .any(|server| server.built_in && server.base_url.trim_end_matches('/') == origin);
    if built_in {
        "AFFiNE Cloud".to_owned()
    } else {
        origin
    }
}

impl SettingsModal {
    /// The red `Delete your account` row. It opens the confirmation.
    pub(super) fn account_delete_section(
        &self,
        locale: Locale,
        scope: &AccountScope,
        known_email: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let server = server_name(self.shell.read(app), scope);
        let title = affine_i18n::settings_cloud_delete_from_server(locale, &server);
        let content = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .min_w_0()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.danger)
                    .child(title.clone()),
            )
            .child(description_text(
                Key::SettingsCloudDeleteDesc.t(locale),
                palette,
            ));
        let arrow = svg()
            .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
            .size(px(16.0))
            .flex_shrink(0.0)
            .text_color(palette.text_secondary);
        let row = div()
            .id(ROW_ID)
            .snapshot(ui::snap_id!("{ROW_ID}"), Some(ui::snap_id!("{MODAL_ID}")))
            .snapshot_text(title)
            .relative()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .p(px(10.0))
            .rounded(px(8.0))
            .border_1()
            .child(content)
            .child(arrow);
        // The confirmation compares the input with the account email, so it waits for one.
        if !known_email {
            let row = row
                .border_color(ui::transparent_black())
                .opacity(0.45)
                .cursor(ui::CursorStyle::Arrow);
            return section(None, [div().child(row)], palette);
        }
        let prompt = DeleteAccountPrompt::keyed(window, app);
        let stop = focus_stop(ROW_ID, stops, window, app);
        let focused = stop.handle.is_focused(window);
        let keyboard = window.last_input_was_keyboard();
        let open = {
            let (prompt, shell, opener) = (prompt, self.shell.downgrade(), stop.handle.clone());
            let target = scope.clone();
            Rc::new(move |app: &mut App| {
                DeleteAccountPrompt::open(&prompt, &shell, target.clone(), opener.clone(), app);
            })
        };
        let click_open = open.clone();
        let down_focus = stop.handle.clone();
        let key_stop = stop.clone();
        let row = row
            .snapshot_focused(focused)
            .track_focus(&stop.handle)
            .border_color(if focused && keyboard {
                palette.accent
            } else {
                ui::transparent_black()
            })
            .hover(move |style| style.bg(palette.hover_overlay))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, window, app| {
                window.focus(&down_focus, app);
            })
            .on_click(move |_, _, app| click_open(app))
            .on_key_down(move |event, window, app| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && !event.keystroke.modifiers.modified()
                {
                    key_stop.reveal(window);
                    open(app);
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
            .child(stop.probe());
        section(None, [div().child(row)], palette)
    }
}

/// What the confirmation shows.
enum Stage {
    /// The email input and the `Delete` button.
    Confirm { error: Option<&'static str> },
    /// The server refused: the account owns a team workspace.
    TeamOwner,
    /// The account is gone.
    Deleted,
}

#[allow(clippy::too_many_arguments)]
fn footer_button(
    id: &'static str,
    label: &'static str,
    handle: &FocusHandle,
    fill: ui::Hsla,
    text: ui::Hsla,
    enabled: bool,
    palette: DesktopPalette,
    window: &Window,
    action: Rc<dyn Fn(&mut Window, &mut App)>,
) -> Stateful<Div> {
    let button = div()
        .id(id)
        .snapshot(ui::snap_id!("{id}"), Some(ui::snap_id!("{FOOTER_ID}")))
        .snapshot_text(label)
        .snapshot_focused(handle.is_focused(window))
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .justify_center()
        .h(px(28.0))
        .px(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(
            if handle.is_focused(window) && window.last_input_was_keyboard() {
                palette.accent
            } else {
                palette.border
            },
        )
        .bg(fill)
        .text_color(text)
        .text_size(px(12.0))
        .line_height(px(20.0))
        .font_weight(FontWeight::MEDIUM)
        .child(label);
    if !enabled {
        return button.opacity(0.5);
    }
    let click = action.clone();
    button
        .track_focus(handle)
        .cursor_pointer()
        .hover(move |style| style.opacity(0.9))
        .on_click(move |_, window, app| {
            app.stop_propagation();
            click(window, app);
        })
        .on_key_down(move |event, window, app| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !event.keystroke.modifiers.modified()
            {
                action(window, app);
                window.prevent_default();
                app.stop_propagation();
            }
        })
}

pub(super) fn render_delete_account_overlay(
    prompt: &Entity<DeleteAccountPrompt>,
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    mode: ThemeMode,
    tab_inputs: &super::SettingsTabInputs,
    window: &mut Window,
    app: &mut App,
) -> Option<ui::AnyElement> {
    let state = prompt.read(app);
    let scope = state.target.clone()?;
    let generation = state.generation;
    let layer_focus = state.focus.clone();
    let buttons = state.buttons.clone();
    let view = shell.read(app);
    let locale = view.state().locale();
    let server = server_name(view, &scope);
    let entry = view
        .cloud
        .settings
        .accounts
        .get(&scope)
        .cloned()
        .unwrap_or_default();
    let deleted = view.cloud.settings.deleted_account.as_ref() == Some(&scope);
    let shell_weak = shell.downgrade();
    // A session that ends while the confirmation is open closes it. Only a deletion of this
    // window reports the account as deleted.
    if !deleted && view.cloud.access(&scope) != AccountAccess::Active {
        let prompt = prompt.clone();
        window.defer(app, move |window, app| {
            DeleteAccountPrompt::close(&prompt, &shell_weak, window, app);
        });
        return None;
    }
    let email = account_email(view, &scope);
    let stage = if deleted {
        Stage::Deleted
    } else {
        match &entry.delete_error {
            Some(DeleteAccountError::OwnsTeamWorkspace) => Stage::TeamOwner,
            Some(DeleteAccountError::Failed(error)) => Stage::Confirm {
                error: Some(settings_error_text(error, locale)),
            },
            None => Stage::Confirm { error: None },
        }
    };
    let deleting = entry.deleting;
    let shell = shell_weak;

    let dismiss: Rc<dyn Fn(&mut Window, &mut App)> = {
        let (prompt, shell) = (prompt.clone(), shell.clone());
        Rc::new(move |window, app| DeleteAccountPrompt::close(&prompt, &shell, window, app))
    };
    let mut stops = FocusStops::with_tab_inputs(tab_inputs);
    let tokens = theme_tokens_for(mode);
    let panel_bg = rgba_to_hsla(tokens.background_overlay_panel);
    let mut body = div().flex().flex_col().gap(px(12.0));
    let mut footer = div()
        .snapshot(
            ui::snap_id!("{FOOTER_ID}"),
            Some(ui::snap_id!("{DIALOG_ID}")),
        )
        .flex()
        .flex_wrap()
        .gap(px(20.0))
        .pt(px(32.0));
    footer.style().justify_content = Some(ui::JustifyContent::FlexEnd);
    let initial: FocusHandle;
    let (title, description): (String, String) = match stage {
        Stage::Confirm { error } => {
            let input = keyed_input(
                (INPUT_ID, generation),
                ui::snap_id!("{INPUT_ID}"),
                "",
                Key::SettingsCloudDeletePlaceholder.t(locale),
                deleting || email.is_none(),
                palette,
                None,
                Some({
                    let (shell, scope, email) = (shell.clone(), scope.clone(), email.clone());
                    Rc::new(move |value: String, _: &mut Window, app: &mut App| {
                        if email.as_ref() == Some(&value) {
                            let scope = scope.clone();
                            let _ =
                                shell.update(app, |view, cx| view.delete_cloud_account(scope, cx));
                        }
                    })
                }),
                None,
                &mut stops,
                window,
                app,
            );
            let matches = email.as_deref() == Some(input.read(app).text());
            body = body
                .child(
                    div()
                        .text_size(px(14.0))
                        .line_height(px(22.0))
                        .child(Key::SettingsCloudDeleteConfirmWarning.t(locale)),
                )
                .child(input)
                .children(error.map(|text| {
                    error_line(
                        ui::snap_id!("desktop.settings.account.delete_confirm.error"),
                        text,
                        palette,
                    )
                }));
            initial = stops.first().unwrap_or_else(|| buttons.cancel.clone());
            let confirm_enabled = matches && !deleting;
            let cancel_fill = panel_bg;
            footer = footer
                .child(footer_button(
                    CANCEL_ID,
                    Key::SettingsGeneralCancel.t(locale),
                    &buttons.cancel,
                    cancel_fill,
                    palette.text_primary,
                    !deleting,
                    palette,
                    window,
                    dismiss.clone(),
                ))
                .child(footer_button(
                    CONFIRM_ID,
                    Key::SettingsCloudDeleteButton.t(locale),
                    &buttons.confirm,
                    palette.danger,
                    ui::white(),
                    confirm_enabled,
                    palette,
                    window,
                    {
                        let (shell, scope) = (shell.clone(), scope.clone());
                        Rc::new(move |_, app| {
                            let scope = scope.clone();
                            let _ =
                                shell.update(app, |view, cx| view.delete_cloud_account(scope, cx));
                        })
                    },
                ));
            if !deleting {
                push_focus_stop(buttons.cancel.clone(), Default::default(), &mut stops);
            }
            if confirm_enabled {
                push_focus_stop(buttons.confirm.clone(), Default::default(), &mut stops);
            }
            (
                Key::SettingsCloudDeleteTitle.t(locale).to_owned(),
                affine_i18n::settings_cloud_delete_confirm_server(locale, &server),
            )
        }
        Stage::TeamOwner | Stage::Deleted => {
            let (title, lines) = if matches!(stage, Stage::TeamOwner) {
                (
                    Key::SettingsCloudTeamWarningTitle.t(locale),
                    vec![Key::SettingsCloudTeamWarningDesc.t(locale)],
                )
            } else {
                (
                    Key::SettingsCloudDeletedTitle.t(locale),
                    vec![
                        Key::SettingsCloudDeletedServer.t(locale),
                        Key::SettingsCloudDeletedLocal.t(locale),
                    ],
                )
            };
            body = body.children(
                lines
                    .into_iter()
                    .map(|line| div().text_size(px(14.0)).line_height(px(22.0)).child(line)),
            );
            footer = footer.child(footer_button(
                CONFIRM_ID,
                Key::SettingsCloudConfirm.t(locale),
                &buttons.confirm,
                palette.accent,
                ui::white(),
                true,
                palette,
                window,
                dismiss.clone(),
            ));
            push_focus_stop(buttons.confirm.clone(), Default::default(), &mut stops);
            initial = buttons.confirm.clone();
            (title.to_owned(), String::new())
        }
    };
    push_focus_stop(buttons.close.clone(), Default::default(), &mut stops);
    if prompt.read(app).needs_focus.take() {
        window.focus(&initial, app);
    }

    let close = div()
        .id(CLOSE_ID)
        .snapshot(
            ui::snap_id!("{CLOSE_ID}"),
            Some(ui::snap_id!("{DIALOG_ID}")),
        )
        .snapshot_focused(buttons.close.is_focused(window))
        .track_focus(&buttons.close)
        .absolute()
        .top(px(22.0))
        .right(px(20.0))
        .size(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |style| style.bg(palette.hover_overlay))
        .on_click({
            let dismiss = dismiss.clone();
            move |_, window, app| {
                app.stop_propagation();
                dismiss(window, app);
            }
        })
        .child(
            svg()
                .data(icons::CLOSE.svg.as_bytes())
                .size(px(20.0))
                .text_color(palette.text_secondary),
        );
    let viewport = window.viewport_size();
    let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
    let mut card = div()
        .id(DIALOG_ID)
        .snapshot(
            ui::snap_id!("{DIALOG_ID}"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
        .snapshot_text(title.clone())
        .relative()
        .w(px((width - 20.0).clamp(0.0, 480.0)))
        .flex()
        .flex_col()
        .px(px(24.0))
        .py(px(20.0))
        .rounded(px(12.0))
        .bg(panel_bg)
        .shadow(theme_shadow(mode, "--affine-popover-shadow"))
        .text_color(palette.text_primary)
        .occlude()
        .child(close)
        .child(
            div()
                .snapshot(
                    ui::snap_id!("{DIALOG_ID}.title"),
                    Some(ui::snap_id!("{DIALOG_ID}")),
                )
                .snapshot_text(title.clone())
                .mr(px(24.0))
                .mb(px(12.0))
                .text_size(px(18.0))
                .line_height(px(26.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        );
    if !description.is_empty() {
        card = card.child(
            div()
                .mb(px(12.0))
                .text_size(px(14.0))
                .line_height(px(22.0))
                .child(description),
        );
    }
    card.style().max_size.height = Some(px((height - 32.0).max(0.0)).into());
    let card = card.child(body).child(footer);

    let stops = Rc::new(stops);
    let keys = {
        let stops = stops.clone();
        move |event: &KeyDownEvent, window: &mut Window, app: &mut App| {
            let modifiers = &event.keystroke.modifiers;
            if event.keystroke.key == "tab"
                && !modifiers.control
                && !modifiers.alt
                && !modifiers.platform
            {
                stops.step(modifiers.shift, window, app);
                window.prevent_default();
                app.stop_propagation();
            }
        }
    };
    let layer = div()
        .id("desktop.settings.account.delete_confirm.layer")
        .track_focus(&layer_focus)
        .capture_key_down(keys);
    Some(float_confirm(
        layer,
        "desktop.settings.account.delete_confirm.backdrop",
        card,
        (palette, viewport),
        (&dismiss, deleting),
    ))
}
