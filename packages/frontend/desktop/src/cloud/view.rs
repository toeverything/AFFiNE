//! Account and migration dialogs, plus the session recovery banner.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use affine_client::{auth::SignOutChoice, enable_cloud::EnableCloudPhase};
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::prelude::FluentBuilder as _;
use ui::{
    AnyElement, App, Context, Div, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, SharedString, Stateful, StatefulInteractiveElement, Styled, Window,
    div, px, svg,
};

use super::CloudDialog;
use crate::{CLOSE_ICON_SVG, DesktopFlexExt, DesktopPalette, DesktopShellView};

use ui_tokens::icons::IconDef;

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
        let focus = shell.cloud_focus.clone();
        let Some(dialog) = shell.cloud.dialog.as_ref() else {
            return div();
        };
        let busy = shell.cloud.busy;
        let sign_in = matches!(
            dialog,
            CloudDialog::SignIn {
                server_draft: None,
                ..
            }
        );
        let add_server_dialog = matches!(
            dialog,
            CloudDialog::SignIn {
                server_draft: Some(_),
                ..
            } | CloudDialog::AddServer
        );
        if sign_in {
            let key = ui::ElementId::NamedInteger(
                "desktop.shell.cloud_scroll".into(),
                shell.cloud.dialog_revision,
            );
            let scroll = window
                .use_keyed_state(key, app, |_, _| SignInScroll::default())
                .read(app)
                .clone();
            scroll.target.borrow_mut().take();
            self.scroll = Some(scroll);
        }
        let shell = self.shell.read(app);
        let s = crate::i18n::sign_in(&shell.state.display_language);
        let dialog = match shell.cloud.dialog.as_ref() {
            Some(dialog) => dialog,
            None => return div(),
        };
        let (title, body) = match dialog {
            CloudDialog::SignIn {
                server_draft: None, ..
            } => (s.sign_in_title, self.sign_in(window, app)),
            CloudDialog::SignIn {
                server_draft: Some(_),
                ..
            }
            | CloudDialog::AddServer => (s.add_server_title, self.add_server(window, app)),
            CloudDialog::SignOut {
                scope,
                pending_count,
                choice,
            } => {
                let scope = scope.clone();
                let pending_count = *pending_count;
                let waiting = *choice == Some(SignOutChoice::WaitUntilSynced);
                (
                    "Sign out",
                    self.sign_out(scope, pending_count, waiting, busy, app),
                )
            }
            CloudDialog::EnableCloud => {
                let phase = shell.cloud.migration_phase.clone();
                let cancel_only = shell.cloud.migration_cancel;
                let candidates = shell.cloud.migration_candidates.clone();
                (
                    "Enable AFFiNE Cloud",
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
            Some(s.sign_in_failed.to_owned())
        } else {
            shell.cloud.error.as_deref().map(|error| {
                if add_server_dialog {
                    crate::i18n::localize_server_error(error, s)
                } else {
                    crate::i18n::localize_sign_in_error(error, s)
                }
            })
        };
        let dismiss = self.shell.downgrade();
        let escape = self.shell.downgrade();
        let screen = window.viewport_size();
        let width = (f32::from(screen.width) - 32.0).clamp(0.0, 400.0);
        let available_height = (f32::from(screen.height) - 32.0).max(0.0);
        let height = if sign_in {
            available_height.min(650.0)
        } else {
            available_height
        };
        let close_id = "desktop.shell.cloud_close";
        let close_shell = self.shell.downgrade();
        let close = div()
            .id(close_id)
            .snapshot(close_id, Some(MODAL_ID))
            .snapshot_text(s.close)
            .focus_visible(move |style| style.border_1().border_color(palette.accent))
            .size(px(32.0))
            .flex_shrink(0.0)
            .rounded(px(16.0))
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .data(CLOSE_ICON_SVG)
                    .size(px(16.0))
                    .text_color(palette.text_secondary),
            )
            .tab_index(0)
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_color))
            .on_click(move |_, _, app| {
                let _ = close_shell.update(app, |shell, cx| shell.leave_cloud_dialog(cx));
            });
        let mut panel = div()
            .id(MODAL_ID)
            .snapshot(MODAL_ID, Some("desktop.shell.root"))
            .track_focus(&focus)
            .tab_group()
            .occlude()
            .w(px(width))
            .p(px(24.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated)
            .shadow(crate::theme_shadow(theme, "--affine-popover-shadow"))
            .flex()
            .flex_col()
            .gap(px(16.0))
            .on_key_down(move |event, window, app| {
                let stroke = &event.keystroke;
                if stroke.key == "escape" && !stroke.modifiers.modified() {
                    let _ = escape.update(app, |shell, cx| shell.escape_cloud_dialog(cx));
                    window.prevent_default();
                    app.stop_propagation();
                } else if stroke.key == "tab"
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
        let content = div()
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .gap(px(if sign_in { 10.0 } else { 16.0 }))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_shrink(0.0)
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .when(sign_in, |header| header.flex_col().items_center())
                    .children(sign_in.then(|| self.sign_in_logo()))
                    .child(
                        div()
                            .snapshot("desktop.shell.cloud_title", Some(MODAL_ID))
                            .snapshot_text(title)
                            .when(sign_in, |title| {
                                title.w_full().text_align(ui::TextAlign::Center)
                            })
                            .text_size(px(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child(title),
                    )
                    .child(close.when(sign_in, |close| {
                        close.absolute().right(px(-20.0)).top(px(-17.0))
                    })),
            )
            .child(div().flex_shrink(0.0).child(body))
            .children(error.filter(|_| !sign_in).map(|error| {
                div()
                    .snapshot("desktop.shell.cloud_error", Some(MODAL_ID))
                    .snapshot_text(error.clone())
                    .text_size(px(13.0))
                    .text_color(palette.danger)
                    .child(error)
            }));
        if let Some(scroll) = self.scroll {
            let inset = if width < 340.0 { 20.0 } else { 40.0 };
            let content = content.px(px(inset)).pt(px(28.0)).pb(px(20.0));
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
                });
        } else {
            panel.style().overflow.y = Some(ui::Overflow::Scroll);
            panel = panel.child(content);
        }
        panel.style().max_size.height = Some(px(height).into());
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(crate::workbench::backdrop(
                "desktop.shell.cloud_backdrop",
                palette,
                move |_, _, app| {
                    let _ = dismiss.update(app, |shell, cx| shell.leave_cloud_dialog(cx));
                },
            ))
            .child(panel)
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
    fn sign_out(
        &self,
        scope: affine_store::AccountScope,
        pending: usize,
        waiting: bool,
        busy: bool,
        app: &mut App,
    ) -> AnyElement {
        let mut body = div().flex().flex_col().gap(px(8.0)).child(note(
            if waiting {
                format!("Waiting for {pending} changes to sync.")
            } else {
                format!("{pending} changes have not synced. Choose what to do before signing out.")
            },
            self.palette,
        ));
        if !waiting {
            for (id, label, choice) in [
                (
                    "desktop.shell.cloud_wait",
                    "Wait until synced",
                    SignOutChoice::WaitUntilSynced,
                ),
                (
                    "desktop.shell.cloud_copy",
                    "Save local copy & sign out",
                    SignOutChoice::SaveLocalCopyThenSignOut,
                ),
                (
                    "desktop.shell.cloud_discard",
                    "Discard unsynced changes & sign out",
                    SignOutChoice::DiscardUnsyncedAndSignOut,
                ),
            ] {
                let scope = scope.clone();
                body = body.child(self.action(
                    id,
                    label,
                    choice == SignOutChoice::WaitUntilSynced,
                    busy,
                    move |shell, cx| {
                        shell.sign_out_cloud(scope.clone(), Some(choice), cx);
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
        let description = match phase {
            None | Some(EnableCloudPhase::Local) => {
                "Sync this workspace across your devices. You can keep editing while it uploads."
            }
            Some(EnableCloudPhase::Preparing) => "Preparing your workspace for upload.",
            Some(EnableCloudPhase::PendingConfirmation) => {
                "Checking whether the cloud workspace was created."
            }
            Some(EnableCloudPhase::Copying | EnableCloudPhase::CatchingUp) => {
                "Uploading your documents and files."
            }
            Some(EnableCloudPhase::Switching | EnableCloudPhase::Cloud) => {
                "Verifying the cloud copy and switching workspaces."
            }
        };
        let rows = candidates
            .into_iter()
            .enumerate()
            .map(|(index, id)| {
                self.action(
                    format!("desktop.shell.cloud_candidate.{index}"),
                    format!("Use workspace {id}"),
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
                    match phase {
                        None => "Enable AFFiNE Cloud",
                        Some(EnableCloudPhase::PendingConfirmation) => "Check again",
                        Some(EnableCloudPhase::Preparing) => "Retry",
                        _ => "Continue",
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
                    "Cancel upload",
                    false,
                    busy,
                    |shell, cx| shell.cancel_enable_cloud(cx),
                    app,
                )
            }))
            .into_any_element()
    }

    fn action(
        &self,
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        primary: bool,
        disabled: bool,
        activate: impl Fn(&mut DesktopShellView, &mut Context<DesktopShellView>) + 'static,
        _app: &mut App,
    ) -> ui::Stateful<ui::Div> {
        let shell = self.shell.downgrade();
        action_button(id, title, self.palette, primary, disabled).when(!disabled, |el| {
            el.on_click(move |_, _, app| {
                let _ = shell.update(app, |shell, cx| activate(shell, cx));
            })
        })
    }
}

pub(super) enum SignInButton {
    Accent,
    Outline,
    Link,
}

impl CloudModal {
    pub(super) fn sign_in_action(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        icon: Option<IconDef>,
        disabled: bool,
        activate: impl Fn(&mut DesktopShellView, &mut Context<DesktopShellView>) + 'static,
    ) -> Stateful<Div> {
        self.sign_in_control(id, label, icon, SignInButton::Outline, disabled, activate)
    }

    pub(super) fn sign_in_link(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        icon: Option<IconDef>,
        disabled: bool,
        activate: impl Fn(&mut DesktopShellView, &mut Context<DesktopShellView>) + 'static,
    ) -> ui::Stateful<ui::Div> {
        self.sign_in_control(id, label, icon, SignInButton::Link, disabled, activate)
    }

    fn sign_in_control(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        icon: Option<IconDef>,
        style: SignInButton,
        disabled: bool,
        activate: impl Fn(&mut DesktopShellView, &mut Context<DesktopShellView>) + 'static,
    ) -> Stateful<Div> {
        let shell = self.shell.downgrade();
        self.sign_in_button(id, label, icon, style, disabled)
            .when(!disabled, |button| {
                button.on_click(move |_, _, app| {
                    let _ = shell.update(app, |shell, cx| activate(shell, cx));
                })
            })
    }

    pub(super) fn sign_in_button(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        icon: Option<IconDef>,
        style: SignInButton,
        disabled: bool,
    ) -> Stateful<Div> {
        let palette = self.palette;
        let id = id.into();
        let label = label.into();
        let primary = matches!(style, SignInButton::Accent);
        let link = matches!(style, SignInButton::Link);
        let fg = if disabled {
            palette.text_primary.opacity(0.65)
        } else if primary {
            ui::rgb(0xffffff).into()
        } else {
            palette.text_primary
        };
        div()
            .id(id.clone())
            .snapshot(id, Some(MODAL_ID))
            .snapshot_text(label.clone())
            .when(!link, |button| button.w_full())
            .min_h(px(if link { 26.0 } else { 34.0 }))
            .px(px(if link { 4.0 } else { 8.0 }))
            .py(px(5.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(if link {
                palette.bg_elevated.alpha(0.0)
            } else if primary && !disabled {
                palette.accent
            } else {
                palette.border
            })
            .bg(if link {
                palette.bg_elevated.alpha(0.0)
            } else if disabled {
                palette.bg_surface
            } else if primary {
                palette.accent
            } else {
                palette.bg_elevated
            })
            .text_color(fg)
            .text_size(px(13.0))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .when(!disabled, |button| {
                button
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(move |style| {
                        if primary {
                            style
                        } else {
                            style.bg(palette.hover_color)
                        }
                    })
                    .focus_visible(move |style| {
                        style.border_color(if primary {
                            palette.text_primary
                        } else {
                            palette.accent
                        })
                    })
            })
            .children(icon.map(|icon| {
                svg()
                    .data(icon.svg.as_bytes())
                    .size(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(fg)
            }))
            .child(label)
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
    div()
        .id(id.clone())
        .snapshot(id, None)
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
            ui::rgb(0xffffff).into()
        } else {
            palette.text_primary
        })
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .flex()
        .items_center()
        .justify_center()
        .when(disabled, |el| el.opacity(0.55))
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
