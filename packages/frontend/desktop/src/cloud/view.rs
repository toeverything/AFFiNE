//! Account and migration dialogs, plus the session recovery banner.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use affine_client::{auth::SignOutChoice, enable_cloud::EnableCloudPhase};
use affine_i18n::Key;
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::prelude::FluentBuilder as _;
use ui::{
    AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window, div, px, svg,
};

use super::{
    CloudDialog,
    sign_in_style::{SignInTokens, sign_in_logo},
};
use crate::{
    CLOSE_ICON_SVG, DesktopFlexExt, DesktopPalette, DesktopShellView, motion::OverlayTransform,
};

pub(super) const MODAL_ID: &str = "desktop.shell.cloud_dialog";

pub(crate) fn modal(
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    ui::ViewElement::new(CloudModal {
        shell: cx.entity(),
        palette,
        scroll: None,
    })
}

pub(super) struct CloudModal {
    pub(super) shell: Entity<DesktopShellView>,
    pub(super) palette: DesktopPalette,
    pub(super) scroll: Option<SignInScroll>,
}

impl RenderOnce for CloudModal {
    fn render(mut self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let shell = self.shell.read(app);
        let palette = self.palette;
        let theme = shell.state.theme;
        let tokens = SignInTokens::for_theme(theme);
        let focus = shell.cloud_focus.clone();
        let Some(dialog) = shell.cloud.dialog.as_ref() else {
            return div().into_any_element();
        };
        let busy = shell.cloud.busy;
        let sign_in_modal = matches!(dialog, CloudDialog::SignIn { .. });
        let add_server_dialog = matches!(
            dialog,
            CloudDialog::SignIn {
                server_draft: Some(_),
                ..
            } | CloudDialog::AddServer
        );
        if sign_in_modal {
            let key: ui::ElementId =
                ("desktop.shell.cloud_scroll", shell.cloud.dialog_revision).into();
            let scroll = window
                .use_keyed_state(key, app, |_, _| SignInScroll::default())
                .read(app)
                .clone();
            scroll.target.borrow_mut().take();
            self.scroll = Some(scroll);
        }
        let shell = self.shell.read(app);
        let locale = shell.state.locale();
        let dialog = match shell.cloud.dialog.as_ref() {
            Some(dialog) => dialog,
            None => return div().into_any_element(),
        };
        let subtitle = match dialog {
            CloudDialog::SignIn {
                server_draft: Some(_),
                ..
            } => Some(Key::CloudSignInAddServer.t(locale).to_owned()),
            CloudDialog::SignIn { origin, .. } => {
                let server = shell
                    .cloud
                    .servers
                    .iter()
                    .find(|entry| entry.base_url == origin.as_str());
                let name = server
                    .and_then(|entry| entry.config.as_ref()?.get("name")?.as_str())
                    .filter(|name| !name.is_empty());
                let host = origin
                    .as_str()
                    .split_once("://")
                    .map_or(origin.as_str(), |(_, host)| host);
                Some(name.unwrap_or(host).to_owned())
            }
            _ => None,
        };
        let (title, body) = match dialog {
            CloudDialog::SignIn {
                server_draft: None, ..
            } => (
                Key::CloudSignInSignInTitle.t(locale),
                self.sign_in(tokens, window, app),
            ),
            CloudDialog::SignIn {
                server_draft: Some(_),
                ..
            }
            | CloudDialog::AddServer => (
                Key::CloudSignInAddServerTitle.t(locale),
                self.add_server(tokens, window, app),
            ),
            CloudDialog::SignOut {
                scope,
                pending_count,
                choice,
                mode,
                session_epoch,
            } => {
                let scope = scope.clone();
                let pending_count = *pending_count;
                let waiting = *choice == Some(SignOutChoice::WaitUntilSynced);
                let mode = *mode;
                let session_epoch = *session_epoch;
                (
                    Key::CloudDialogSignOutTitle.t(locale),
                    self.sign_out(
                        scope,
                        pending_count,
                        waiting,
                        mode,
                        session_epoch,
                        busy,
                        app,
                    ),
                )
            }
            CloudDialog::EnableCloud => {
                let phase = shell.cloud.migration_phase.clone();
                let cancel_only = shell.cloud.migration_cancel;
                let candidates = shell.cloud.migration_candidates.clone();
                (
                    Key::CloudDialogEnableTitle.t(locale),
                    self.enable_cloud(phase, candidates, cancel_only, busy, app),
                )
            }
        };
        let shell = self.shell.read(app);
        let error = if matches!(
            shell.cloud.dialog,
            Some(CloudDialog::SignIn {
                oauth_error: true,
                ..
            })
        ) {
            Some(Key::CloudSignInSignInFailed.t(locale).to_owned())
        } else {
            shell.cloud.error.as_deref().map(|error| {
                if add_server_dialog {
                    crate::locale_format::localize_server_error(locale, error)
                } else {
                    crate::locale_format::localize_sign_in_error(locale, error)
                }
            })
        };
        let dismiss = self.shell.downgrade();
        let screen = window.viewport_size();
        let width = (f32::from(screen.width) - 32.0).clamp(0.0, 400.0);
        let available_height = (f32::from(screen.height) - 32.0).max(0.0);
        let min_height = if sign_in_modal {
            available_height.min(550.0)
        } else {
            0.0
        };
        let height = if sign_in_modal {
            available_height.min(650.0)
        } else {
            available_height
        };
        let close_shell = self.shell.downgrade();
        let make_close = move || {
            let close_id = "desktop.shell.cloud_close";
            let close_shell = close_shell.clone();
            div()
                .id(close_id)
                .snapshot(
                    ui::snap_id!("desktop.shell.cloud_close"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(Key::CloudSignInClose.t(locale))
                .focus_visible(move |style| style.border_1().border_color(palette.accent))
                .size(px(if sign_in_modal { 24.0 } else { 32.0 }))
                .flex_shrink(0.0)
                .rounded(px(if sign_in_modal { 4.0 } else { 16.0 }))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .data(CLOSE_ICON_SVG)
                        .size(px(if sign_in_modal { 20.0 } else { 16.0 }))
                        .text_color(if sign_in_modal {
                            tokens.icon_primary
                        } else {
                            palette.text_secondary
                        }),
                )
                .tab_index(0)
                .cursor_pointer()
                .hover(move |style| style.bg(palette.hover_overlay))
                .on_click(move |_, _, app| {
                    let _ = close_shell.update(app, |shell, cx| shell.leave_cloud_dialog(cx));
                })
        };
        let mut panel = div()
            .id(MODAL_ID)
            .snapshot(
                ui::snap_id!("desktop.shell.cloud_dialog"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .track_focus(&focus)
            .tab_group()
            .occlude()
            .relative()
            .w(px(width))
            .when(sign_in_modal, |panel| panel.min_h(px(min_height)))
            .p(px(24.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(palette.border)
            .bg(if sign_in_modal {
                tokens.panel_bg
            } else {
                palette.bg_elevated
            })
            .shadow(crate::theme_shadow(theme, "--affine-popover-shadow"))
            .flex()
            .flex_col()
            .gap(px(16.0))
            .on_key_down(move |event, window, app| {
                let stroke = &event.keystroke;
                if stroke.key == "tab"
                    && !stroke.modifiers.platform
                    && !stroke.modifiers.alt
                    && !stroke.modifiers.control
                {
                    if stroke.modifiers.shift {
                        window.focus_prev(app);
                    } else {
                        window.focus_next(app);
                    }
                    window.prevent_default();
                    app.stop_propagation();
                }
            });
        let header = if sign_in_modal {
            div()
                .flex()
                .flex_col()
                .flex_shrink(0.0)
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(sign_in_logo(tokens))
                        .child(
                            div()
                                .snapshot(
                                    ui::snap_id!("desktop.shell.cloud_title"),
                                    Some(ui::snap_id!("{MODAL_ID}")),
                                )
                                .snapshot_text(title)
                                .text_size(px(20.0))
                                .line_height(px(28.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child(title),
                        ),
                )
                .children(subtitle.map(|sub| {
                    div()
                        .text_size(px(22.0))
                        .line_height(px(28.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(sub)
                }))
        } else {
            div()
                .relative()
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .snapshot(
                            ui::snap_id!("desktop.shell.cloud_title"),
                            Some(ui::snap_id!("{MODAL_ID}")),
                        )
                        .snapshot_text(title)
                        .text_size(px(20.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(title),
                )
                .child(make_close())
        };
        let content = div()
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .gap(px(if sign_in_modal { 20.0 } else { 16.0 }))
            .child(header)
            .child(div().flex_1().flex().flex_col().child(body))
            .children(error.filter(|_| !sign_in_modal).map(|error| {
                div()
                    .snapshot(
                        ui::snap_id!("desktop.shell.cloud_error"),
                        Some(ui::snap_id!("{MODAL_ID}")),
                    )
                    .snapshot_text(error.clone())
                    .text_size(px(13.0))
                    .text_color(palette.danger)
                    .child(error)
            }));
        if let Some(scroll) = self.scroll {
            let inset = if width < 340.0 { 20.0 } else { 40.0 };
            let content = content
                .px(px(inset))
                .pt(px(44.0))
                .pb(px(20.0))
                .min_h(px((min_height - 2.0).max(0.0)));
            let axis = scroll.axis.clone();
            panel = panel
                .p(px(0.0))
                .overflow_hidden()
                .on_scroll(move |event, window, app| {
                    let mut current = axis.get();
                    if current.apply(wheel_delta(event, 0.0).1) {
                        axis.set(current);
                        window.refresh();
                    }
                    app.stop_propagation();
                })
                .child(SignInScrollElement {
                    content: content.into_any_element(),
                    scroll,
                    input_focus: None,
                })
                .when(sign_in_modal, |panel| {
                    panel.child(make_close().absolute().top(px(20.0)).right(px(14.0)))
                });
        } else {
            panel.style().overflow.y = Some(ui::Overflow::Scroll);
            panel = panel.child(content);
        }
        panel.style().max_size.height = Some(px(height).into());
        let persistent = shell
            .cloud
            .dialog
            .as_ref()
            .is_some_and(CloudDialog::persistent);
        let mut mask = div()
            .id("desktop.shell.cloud_backdrop")
            .absolute()
            .inset_0()
            .snapshot(
                ui::snap_id!("desktop.shell.cloud_backdrop"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .occlude()
            .bg(palette.scrim);
        if !persistent {
            mask = crate::confirm_modal::backdrop_press(mask);
        }
        let (mask_style, card_style) = crate::motion::modal_enter_styles(
            MODAL_ID,
            ui_kit::motion::MODAL_FADE_SCALE,
            window,
            app,
        );
        let layer = div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(mask_style.wrap(mask.into_any_element(), OverlayTransform::MASK_FADE))
            .child(card_style.wrap(panel.into_any_element(), OverlayTransform::MODAL_FADE_SCALE));
        ui_kit::dismiss_layer("desktop.shell.cloud_layer", layer, move |_, app| {
            let _ = dismiss.update(app, |shell, cx| shell.leave_cloud_dialog(cx));
        })
        .blocking(true)
        .persistent(persistent)
        .restore_focus(false)
        .into_any_element()
    }
}

#[derive(Clone, Default)]
pub(super) struct SignInScroll {
    axis: Rc<Cell<ScrollAxis>>,
    target: Rc<RefCell<Option<(ui::FocusHandle, ui::LayoutId)>>>,
    previous_focus: Rc<RefCell<Option<ui::FocusHandle>>>,
}

impl SignInScroll {
    pub(super) fn track(
        &self,
        input: AnyElement,
        focus: ui::FocusHandle,
    ) -> impl IntoElement + use<> {
        SignInScrollElement {
            content: input,
            scroll: self.clone(),
            input_focus: Some(focus),
        }
    }
}

struct SignInScrollElement {
    content: AnyElement,
    scroll: SignInScroll,
    input_focus: Option<ui::FocusHandle>,
}

impl ui::Element for SignInScrollElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ui::ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        window: &mut Window,
        app: &mut App,
    ) -> (ui::LayoutId, ()) {
        let layout = self.content.request_layout(window, app);
        if let Some(focus) = &self.input_focus
            && focus.is_focused(window)
        {
            *self.scroll.target.borrow_mut() = Some((focus.clone(), layout));
        }
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        bounds: ui::Bounds<ui::Pixels>,
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        if self.input_focus.is_some() {
            self.content.prepaint(window, app);
            return;
        }
        let viewport = window.content_mask().bounds;
        let max = f32::from(bounds.size.height - viewport.size.height);
        let mut axis = ScrollAxis::new(self.scroll.axis.get().offset, max);
        let target = self.scroll.target.borrow_mut().take();
        let old = self
            .scroll
            .previous_focus
            .replace(target.as_ref().map(|(focus, _)| focus.clone()));
        if let Some((focus, layout)) = target
            && old.as_ref() != Some(&focus)
        {
            let item = window.layout_bounds(layout);
            let min = f32::from(item.bottom() - viewport.bottom());
            let max = f32::from(item.top() - viewport.top()).max(min);
            axis = ScrollAxis::new(axis.offset.clamp(min, max), axis.max);
        }
        self.scroll.axis.set(axis);
        window.with_element_offset(ui::point(px(0.0), px(-axis.offset)), |window| {
            self.content.prepaint(window, app);
        });
    }

    fn paint(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        _: ui::Bounds<ui::Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        self.content.paint(window, app);
    }
}

impl CloudModal {
    #[allow(clippy::too_many_arguments)]
    fn sign_out(
        &self,
        scope: affine_store::AccountScope,
        pending: usize,
        waiting: bool,
        mode: super::DesktopSignOutMode,
        session_epoch: Option<u64>,
        busy: bool,
        app: &mut App,
    ) -> AnyElement {
        let locale = self.shell.read(app).state.locale();
        let message = if waiting {
            affine_i18n::cloud_dialog_waiting(locale, &pending)
        } else {
            affine_i18n::cloud_dialog_pending(locale, &pending)
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(note(message, self.palette));
        if !waiting {
            for (id, label, choice) in [
                (
                    "desktop.shell.cloud_wait",
                    Key::CloudDialogWait.t(locale),
                    SignOutChoice::WaitUntilSynced,
                ),
                (
                    "desktop.shell.cloud_copy",
                    Key::CloudDialogSave.t(locale),
                    SignOutChoice::SaveLocalCopyThenSignOut,
                ),
                (
                    "desktop.shell.cloud_discard",
                    Key::CloudDialogDiscard.t(locale),
                    SignOutChoice::DiscardUnsyncedAndSignOut,
                ),
            ] {
                let scope = scope.clone();
                body = body.child(self.action(
                    id,
                    ui::snap_id!("{id}"),
                    label,
                    choice == SignOutChoice::WaitUntilSynced,
                    busy,
                    move |shell, cx| match mode {
                        super::DesktopSignOutMode::RevokeAllDevices => {
                            shell.revoke_all_cloud_sessions(
                                scope.clone(),
                                session_epoch,
                                Some(choice),
                                cx,
                            )
                        }
                        super::DesktopSignOutMode::RevokeCurrentDevice => {
                            shell.revoke_current_cloud_session(
                                scope.clone(),
                                session_epoch,
                                Some(choice),
                                cx,
                            )
                        }
                        super::DesktopSignOutMode::SignOut => {
                            shell.sign_out_cloud(scope.clone(), Some(choice), cx);
                        }
                    },
                    app,
                ));
            }
        }
        body.into_any_element()
    }

    fn enable_cloud(
        &self,
        phase: Option<EnableCloudPhase>,
        candidates: Vec<String>,
        cancel_only: bool,
        busy: bool,
        app: &mut App,
    ) -> AnyElement {
        let locale = self.shell.read(app).state.locale();
        let description = match phase {
            None | Some(EnableCloudPhase::Local) => Key::CloudDialogDescription.t(locale),
            Some(EnableCloudPhase::Preparing) => Key::CloudDialogPreparing.t(locale),
            Some(EnableCloudPhase::PendingConfirmation) => Key::CloudDialogChecking.t(locale),
            Some(EnableCloudPhase::Copying | EnableCloudPhase::CatchingUp) => {
                Key::CloudDialogUploading.t(locale)
            }
            Some(EnableCloudPhase::Switching | EnableCloudPhase::Cloud) => {
                Key::CloudDialogVerifying.t(locale)
            }
        };
        let rows = candidates
            .into_iter()
            .enumerate()
            .map(|(index, id)| {
                self.action(
                    ("shell-cloud-candidate", index),
                    ui::snap_id!("desktop.shell.cloud_candidate.{index}"),
                    affine_i18n::cloud_dialog_candidate(locale, &id),
                    false,
                    busy || cancel_only,
                    move |shell, cx| shell.adopt_enable_cloud(id.clone(), cx),
                    app,
                )
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(note(description, self.palette))
            .children(rows)
            .children((!cancel_only).then(|| {
                self.action(
                    "desktop.shell.cloud_enable",
                    ui::snap_id!("desktop.shell.cloud_enable"),
                    match phase {
                        None => Key::CloudDialogEnableTitle.t(locale),
                        Some(EnableCloudPhase::PendingConfirmation) => {
                            Key::CloudDialogCheckAgain.t(locale)
                        }
                        Some(EnableCloudPhase::Preparing) => Key::CloudDialogRetry.t(locale),
                        _ => Key::CloudDialogNext.t(locale),
                    },
                    true,
                    busy,
                    |shell, cx| shell.advance_enable_cloud(cx),
                    app,
                )
            }))
            .children(phase.is_some().then(|| {
                self.action(
                    "desktop.shell.cloud_cancel_move",
                    ui::snap_id!("desktop.shell.cloud_cancel_move"),
                    Key::CloudDialogCancelUpload.t(locale),
                    false,
                    busy,
                    |shell, cx| shell.cancel_enable_cloud(cx),
                    app,
                )
            }))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn action(
        &self,
        id: impl Into<ui::ElementId>,
        snapshot: ui::SnapshotId,
        title: impl Into<SharedString>,
        primary: bool,
        disabled: bool,
        activate: impl Fn(&mut DesktopShellView, &mut Context<DesktopShellView>) + 'static,
        _app: &mut App,
    ) -> ui::Stateful<ui::Div> {
        let shell = self.shell.downgrade();
        action_button_with(id.into(), snapshot, title, self.palette, primary, disabled).when(
            !disabled,
            |el| {
                el.on_click(move |_, _, app| {
                    let _ = shell.update(app, |shell, cx| activate(shell, cx));
                })
            },
        )
    }
}

pub(super) fn note(text: impl Into<SharedString>, palette: DesktopPalette) -> ui::Div {
    div()
        .text_size(px(13.0))
        .text_color(palette.text_secondary)
        .child(text.into())
}

pub(crate) fn action_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    palette: DesktopPalette,
    primary: bool,
    disabled: bool,
) -> ui::Stateful<ui::Div> {
    let id = id.into();
    action_button_with(
        id.clone().into(),
        ui::snap_id!("{id}"),
        label,
        palette,
        primary,
        disabled,
    )
}

pub(crate) fn action_button_with(
    id: ui::ElementId,
    snapshot: ui::SnapshotId,
    label: impl Into<SharedString>,
    palette: DesktopPalette,
    primary: bool,
    disabled: bool,
) -> ui::Stateful<ui::Div> {
    let pure_white = crate::theme_color(
        crate::theme_tokens_for(ui_tokens::ThemeMode::Light),
        "--affine-v2-button-pureWhiteText",
        ui_tokens::LIGHT_THEME.background_primary,
    );
    div()
        .id(id)
        .snapshot(snapshot, None)
        .min_h(px(34.0))
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if primary {
            palette.accent
        } else {
            palette.border
        })
        .bg(if primary {
            palette.accent
        } else {
            palette.bg_elevated
        })
        .text_color(if primary {
            pure_white
        } else {
            palette.text_primary
        })
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .flex()
        .items_center()
        .justify_center()
        .when(disabled, |el| el.opacity(0.55).cursor_default())
        .when(!disabled, |el| {
            el.tab_index(0).cursor_pointer().hover(move |style| {
                style.bg(if primary {
                    palette.accent
                } else {
                    palette.hover_color
                })
            })
        })
        .child(label.into())
}
