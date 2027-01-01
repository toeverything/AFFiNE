//! Workspace settings for the name and the shared root avatar.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use affine_i18n::Key;
use affine_store::blob::compute_blob_key;
use ui::{
    App, Div, Entity, InteractiveElement, ParentElement, Styled, StyledImage, WeakEntity, Window,
    div, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, focus_stop},
    navigation::{action, focused_action},
    text_input::{SettingsTextInput, keyed_input},
};
use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView, DesktopWorkspace, WorkspaceKind,
    cloud::{
        profile_image::{PICK_BYTES, prepare_profile_image},
        workspace_avatar::AvatarEditTarget,
    },
};

const NAME_MAX_UTF16: usize = 64;
const NAME: &str = "desktop.settings.preference.workspace_name";
const SAVE: &str = "desktop.settings.preference.save_name";
const AVATAR: &str = "desktop.settings.preference.avatar";
const REMOVE_AVATAR: &str = "desktop.settings.preference.avatar.remove";

pub(super) fn initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map_or_else(|| "?".into(), |ch| ch.to_uppercase().collect())
}

pub(crate) struct WorkspaceAvatar {
    name: String,
    image: Option<Arc<ui::RenderImage>>,
}

impl WorkspaceAvatar {
    pub(crate) fn new(name: &str, image: Option<Arc<ui::RenderImage>>) -> Self {
        Self {
            name: name.to_owned(),
            image,
        }
    }

    pub(crate) fn render(&self, size: f32, radius: f32, palette: DesktopPalette) -> Div {
        if let Some(image) = &self.image {
            return div()
                .size(px(size))
                .flex_shrink(0.0)
                .rounded(px(radius))
                .overflow_hidden()
                .child(
                    ui::img(image.clone())
                        .size_full()
                        .object_fit(ui::ObjectFit::Cover),
                );
        }
        ui_kit::render_colorful_avatar(
            &self.name,
            size,
            radius,
            palette.bg_canvas.l < 0.5,
            palette.bg_pill,
        )
    }
}

#[derive(Clone, Copy, Default)]
enum AvatarFeedback {
    #[default]
    Idle,
    Busy,
    Saved,
    Failed,
    Invalid(Key),
}

#[allow(clippy::too_many_arguments)]
fn workspace_photo_button(
    id: &'static str,
    label: &'static str,
    palette: DesktopPalette,
    disabled: bool,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    activate: Rc<dyn Fn(&mut Window, &mut App)>,
) -> ui::Stateful<Div> {
    let stop = focus_stop(id, stops, window, app);
    let button = if disabled {
        div()
            .id(id)
            .snapshot(ui::snap_id!("{id}"), Some(ui::snap_id!("{MODAL_ID}")))
            .track_focus(&stop.handle)
            .snapshot_focused(stop.handle.is_focused(window))
            .opacity(0.55)
    } else {
        focused_action(id, palette, stop, window, move |window, app| {
            activate(window, app)
        })
    };
    button
        .flex()
        .items_center()
        .justify_center()
        .snapshot_text(label)
}

/// Opens the platform file picker for one image. `done` gets `None` when the person cancels.
#[cfg(not(target_arch = "wasm32"))]
fn pick_workspace_image(
    window: &Window,
    app: &App,
    _accept: &str,
    limit: usize,
    done: impl FnOnce(Result<Option<Vec<u8>>, Key>, &mut Window, &mut App) + 'static,
) {
    use std::io::Read as _;

    let picked = app.prompt_for_paths(ui::PathPromptOptions::default());
    let executor = app.background_executor().clone();
    window
        .spawn(app, async move |cx| {
            let result = match picked.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => {
                        executor
                            .spawn(async move {
                                let mut bytes = Vec::new();
                                std::fs::File::open(path)
                                    .and_then(|file| {
                                        file.take(limit as u64 + 1).read_to_end(&mut bytes)
                                    })
                                    .map(|_| Some(bytes))
                                    .map_err(|_| Key::SettingsCloudAvatarUnreadable)
                            })
                            .await
                    }
                    None => Ok(None),
                },
                Ok(Ok(None)) | Err(_) => Ok(None),
                Ok(Err(_)) => Err(Key::SettingsCloudAvatarUnreadable),
            };
            let _ = cx.update(|window, cx| done(result, window, cx));
        })
        .detach();
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(module = "/src/import_export/browser.js")]
extern "C" {
    fn pick_file_head(accept: &str, max_size: usize) -> js_sys::Promise;
}

#[cfg(target_arch = "wasm32")]
fn pick_workspace_image(
    window: &Window,
    app: &App,
    accept: &str,
    limit: usize,
    done: impl FnOnce(Result<Option<Vec<u8>>, Key>, &mut Window, &mut App) + 'static,
) {
    let picked = pick_file_head(accept, limit + 1);
    window
        .spawn(app, async move |cx| {
            let result = picked
                .await
                .map_err(|_| Key::SettingsCloudAvatarUnreadable)
                .map(|file| {
                    (!file.is_null())
                        .then(|| js_sys::Reflect::get(&file, &"bytes".into()).ok())
                        .flatten()
                        .map(|bytes| js_sys::Uint8Array::new(&bytes).to_vec())
                });
            let _ = cx.update(|window, cx| done(result, window, cx));
        })
        .detach();
}

fn avatar_feedback(feedback: &Entity<AvatarFeedback>, state: AvatarFeedback, app: &mut App) {
    feedback.update(app, |feedback, cx| {
        *feedback = state;
        cx.notify();
    });
}

fn upload_avatar(
    shell: &WeakEntity<DesktopShellView>,
    target: AvatarEditTarget,
    feedback: Entity<AvatarFeedback>,
    bytes: Vec<u8>,
    app: &mut App,
) {
    let updated = shell
        .update(app, |shell, cx| {
            if shell.avatar_edit_target().as_ref() != Some(&target) {
                return false;
            }
            let executor = cx.background_executor().clone();
            let store = shell.collab_runtime.workspace_profile_store.clone();
            let feedback = feedback.clone();
            cx.spawn(async move |shell, cx| {
                let input = prepare_profile_image(bytes, &executor).await;
                let result = match input {
                    Ok(input) => {
                        let key = compute_blob_key(&input.bytes);
                        let still_current = shell
                            .update(cx, |view, _| {
                                view.avatar_edit_target().as_ref() == Some(&target)
                            })
                            .unwrap_or(false);
                        if !still_current {
                            false
                        } else {
                            let persisted = if let Some(scope) = &target.scope {
                                if let Some(store) = store {
                                    store
                                        .write_blob(
                                            scope,
                                            &target.workspace,
                                            &key,
                                            input.mime,
                                            &input.bytes,
                                            false,
                                        )
                                        .await
                                        .is_ok()
                                } else {
                                    false
                                }
                            } else {
                                true
                            };
                            persisted
                                && shell
                                    .update(cx, |view, cx| {
                                        if view.avatar_edit_target().as_ref() != Some(&target) {
                                            return false;
                                        }
                                        if target.scope.is_none()
                                            && view
                                                .store_local_workspace_avatar(
                                                    &target.workspace,
                                                    &key,
                                                    input.bytes,
                                                )
                                                .is_err()
                                        {
                                            return false;
                                        }
                                        view.apply_workspace_avatar(
                                            &target,
                                            &key,
                                            Some(input.thumbnail),
                                            cx,
                                        )
                                        .is_ok()
                                    })
                                    .unwrap_or(false)
                        }
                    }
                    Err(_) => {
                        let _ = feedback.update(cx, |state, cx| {
                            *state = AvatarFeedback::Invalid(Key::SettingsCloudAvatarNotImage);
                            cx.notify();
                        });
                        return;
                    }
                };
                let _ = feedback.update(cx, |state, cx| {
                    *state = if result {
                        AvatarFeedback::Saved
                    } else {
                        AvatarFeedback::Failed
                    };
                    cx.notify();
                });
            })
            .detach();
            true
        })
        .unwrap_or(false);
    if !updated {
        avatar_feedback(&feedback, AvatarFeedback::Idle, app);
    }
}

fn can_edit_profile(shell: &DesktopShellView, workspace_id: &str) -> bool {
    let store = &shell.state().store;
    let workspace = store.active_workspace();
    if workspace.id != workspace_id
        || store.is_readonly_sqlite()
        || store.frozen_workspace_id.as_deref() == Some(workspace_id)
    {
        return false;
    }
    workspace.kind == WorkspaceKind::Local || workspace_owner(shell) == Some(true)
}

pub(super) fn workspace_capabilities(
    shell: &DesktopShellView,
) -> Option<&affine_client::remote::WorkspaceCapabilities> {
    let (scope, remote, _, _) = shell.active_cloud_workspace()?;
    if shell.cloud.access(&scope) != affine_client::AccountAccess::Active
        || shell.collab.members.workspace.as_ref() != Some(&(scope, remote))
    {
        return None;
    }
    shell.collab.members.capabilities()
}

pub(super) fn workspace_owner(shell: &DesktopShellView) -> Option<bool> {
    workspace_capabilities(shell).map(|caps| caps.is_owner)
}

impl SettingsModal {
    pub(super) fn load_workspace_role(&self, app: &mut App) {
        let shell = self.shell.read(app);
        let panel = &shell.collab.members;
        if shell.collab.has_members_port
            && !panel.is_busy()
            && shell
                .active_cloud_workspace()
                .is_some_and(|(scope, remote, _, _)| {
                    shell.cloud.access(&scope) == affine_client::AccountAccess::Active
                        && panel.workspace.as_ref() != Some(&(scope, remote))
                })
        {
            self.shell
                .update(app, |shell, cx| shell.load_workspace_members(true, cx));
        }
    }
}

#[derive(Clone, Copy)]
enum RenameFeedback {
    Saved,
    Failed,
}

impl SettingsModal {
    pub(super) fn workspace_profile(
        &self,
        locale: Locale,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        self.load_workspace_role(app);
        let shell = self.shell.read(app);
        let store = &shell.state().store;
        let workspace = store.active_workspace().clone();
        let can_edit_name = can_edit_profile(shell, &workspace.id);
        let has_avatar = store.derived.active_workspace_avatar_key.is_some();
        let image = match workspace.kind {
            WorkspaceKind::Local => shell
                .cloud
                .workspace_avatar_image(store, None, &workspace.id),
            WorkspaceKind::Cloud => shell
                .active_cloud_workspace()
                .and_then(|(scope, id, _, _)| {
                    shell.cloud.workspace_avatar_image(store, Some(&scope), &id)
                }),
        };
        let target = shell.avatar_edit_target();
        let feedback = window.use_keyed_state(
            (
                "desktop.settings.preference.avatar.feedback",
                ui::hash(&workspace.id),
            ),
            app,
            |_, _| AvatarFeedback::Idle,
        );
        let state = *feedback.read(app);
        let mut avatar = div().relative().flex_shrink(0.0);
        let palette = self.palette;
        let portrait = WorkspaceAvatar::new(&workspace.name, image).render(56.0, 8.0, palette);
        if let Some(target) = target {
            let busy = matches!(state, AvatarFeedback::Busy);
            let picker_feedback = feedback.clone();
            let weak = self.shell.downgrade();
            let choose = {
                let target = target.clone();
                let weak = weak.clone();
                Rc::new(move |window: &mut Window, app: &mut App| {
                    if !weak
                        .read_with(app, |view, _| {
                            view.avatar_edit_target().as_ref() == Some(&target)
                        })
                        .unwrap_or(false)
                        || matches!(*picker_feedback.read(app), AvatarFeedback::Busy)
                    {
                        return;
                    }
                    avatar_feedback(&picker_feedback, AvatarFeedback::Busy, app);
                    let (target, feedback, weak) =
                        (target.clone(), picker_feedback.clone(), weak.clone());
                    pick_workspace_image(
                        window,
                        app,
                        "image/gif,image/jpeg,image/jpg,image/png,image/svg+xml",
                        PICK_BYTES,
                        move |result, _, app| match result {
                            Ok(Some(bytes)) if bytes.is_empty() => avatar_feedback(
                                &feedback,
                                AvatarFeedback::Invalid(Key::SettingsCloudAvatarEmpty),
                                app,
                            ),
                            Ok(Some(bytes)) if bytes.len() > PICK_BYTES => avatar_feedback(
                                &feedback,
                                AvatarFeedback::Invalid(Key::SettingsCloudAvatarTooLarge),
                                app,
                            ),
                            Ok(Some(bytes)) => upload_avatar(&weak, target, feedback, bytes, app),
                            Ok(None) => avatar_feedback(&feedback, AvatarFeedback::Idle, app),
                            Err(error) => {
                                avatar_feedback(&feedback, AvatarFeedback::Invalid(error), app)
                            }
                        },
                    );
                })
            };
            const AVATAR_HOVER: &str = "workspace-settings-avatar";
            avatar = avatar.child(
                workspace_photo_button(
                    AVATAR,
                    Key::SettingsCloudReplacePhoto.t(locale),
                    palette,
                    busy,
                    stops,
                    window,
                    app,
                    choose,
                )
                .group(AVATAR_HOVER)
                .size(px(56.0))
                .rounded(px(8.0))
                .overflow_hidden()
                .child(portrait)
                .when(!busy, |button| {
                    button.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(0.0)
                            .group_hover(AVATAR_HOVER, |style| style.opacity(1.0))
                            .bg(ui::black().opacity(0.4))
                            .child(
                                svg()
                                    .data(icons::IMAGE.svg.as_bytes())
                                    .size(px(24.0))
                                    .text_color(ui::white()),
                            ),
                    )
                }),
            );
            if has_avatar {
                let remove_feedback = feedback.clone();
                let remove = Rc::new(move |_: &mut Window, app: &mut App| {
                    let success = weak
                        .update(app, |view, cx| {
                            view.apply_workspace_avatar(&target, "", None, cx).is_ok()
                        })
                        .unwrap_or(false);
                    avatar_feedback(
                        &remove_feedback,
                        if success {
                            AvatarFeedback::Saved
                        } else {
                            AvatarFeedback::Failed
                        },
                        app,
                    );
                });
                avatar = avatar.child(
                    workspace_photo_button(
                        REMOVE_AVATAR,
                        Key::SettingsCloudRemovePhoto.t(locale),
                        palette,
                        busy,
                        stops,
                        window,
                        app,
                        remove,
                    )
                    .absolute()
                    .top(px(-4.0))
                    .right(px(-4.0))
                    .size(px(20.0))
                    .rounded(px(10.0))
                    .bg(palette.bg_elevated)
                    .child(
                        svg()
                            .data(icons::CLOSE.svg.as_bytes())
                            .size(px(14.0))
                            .text_color(palette.text_secondary),
                    ),
                );
            }
        } else {
            avatar = avatar.child(portrait);
        }

        let notice = match state {
            AvatarFeedback::Idle | AvatarFeedback::Busy => None,
            AvatarFeedback::Saved => {
                Some((Key::SettingsCloudSaved.t(locale), palette.text_secondary))
            }
            AvatarFeedback::Failed => {
                Some((Key::SettingsAdminErrorFailed.t(locale), palette.danger))
            }
            AvatarFeedback::Invalid(error) => Some((error.t(locale), palette.danger)),
        };
        let mut fields = div()
            .flex()
            .flex_wrap()
            .gap(px(20.0))
            .child(avatar)
            .child(self.workspace_name(&workspace, can_edit_name, locale, stops, window, app));
        fields.style().align_items = Some(ui::AlignItems::FlexEnd);
        div().flex().flex_col().gap(px(8.0)).child(fields).children(
            notice.map(|(text, color)| div().text_size(px(12.0)).text_color(color).child(text)),
        )
    }

    fn workspace_name(
        &self,
        workspace: &DesktopWorkspace,
        can_edit: bool,
        locale: Locale,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let feedback = window.use_keyed_state(
            (
                "desktop.settings.preference.workspace_name.feedback",
                ui::hash(&workspace.id),
            ),
            app,
            |_, _| None::<RenameFeedback>,
        );
        let input_handle = Rc::new(RefCell::new(None::<WeakEntity<SettingsTextInput>>));
        let shell = self.shell.downgrade();
        let submit = {
            let id = workspace.id.clone();
            let field = input_handle.clone();
            let feedback = feedback.clone();
            let committed = workspace.name.clone();
            Rc::new(move |value: String, window: &mut Window, app: &mut App| {
                let name = value.trim().to_owned();
                if name == committed || name.is_empty() {
                    return;
                }
                let ok = shell
                    .update(app, |shell, cx| {
                        can_edit_profile(shell, &id)
                            && shell.state().store.active_workspace().name != name
                            && name.encode_utf16().count() <= NAME_MAX_UTF16
                            && shell.rename_active_workspace(&name, cx)
                    })
                    .unwrap_or(false);
                let field = field.borrow().clone();
                let source = if ok { name } else { committed.clone() };
                // The text input can be the caller of this callback.
                window.defer(app, move |_, app| {
                    if let Some(field) = field {
                        let _ = field.update(app, |field, cx| field.commit_source(&source, cx));
                    }
                });
                feedback.update(app, |feedback, cx| {
                    *feedback = Some(if ok {
                        RenameFeedback::Saved
                    } else {
                        RenameFeedback::Failed
                    });
                    cx.notify();
                });
            })
        };
        let change_feedback = feedback.clone();
        let input = keyed_input(
            (NAME, ui::hash(&workspace.id)),
            ui::snap_id!("{NAME}"),
            &workspace.name,
            Key::SettingsGeneralWorkspaceNamePlaceholder.t(locale),
            !can_edit,
            self.palette,
            Some(Rc::new(move |_, _, app| {
                change_feedback.update(app, |feedback, cx| {
                    *feedback = None;
                    cx.notify();
                });
            })),
            Some(submit.clone()),
            None,
            stops,
            window,
            app,
        );
        input.update(app, |input, _| input.limit_utf16(NAME_MAX_UTF16));
        *input_handle.borrow_mut() = Some(input.downgrade());
        let value = input.read(app).text().trim();
        let dirty = can_edit && !value.is_empty() && value != workspace.name;
        let mut wrap = div().w(px(240.0)).min_w_0();
        wrap.style().max_size.width = Some(ui::relative(1.0).into());
        let mut line = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(wrap.child(input.clone()));
        if dirty {
            line = line.child(
                action(
                    SAVE,
                    self.palette,
                    stops,
                    window,
                    app,
                    move |window, app| {
                        submit(input.read(app).text().to_owned(), window, app);
                    },
                )
                .h(px(32.0))
                .px(px(12.0))
                .bg(self.palette.accent_soft)
                .child(Key::SettingsGeneralSave.t(locale)),
            );
        }
        let palette = self.palette;
        let notice = feedback.read(app).map(|feedback| {
            let (text, color) = match feedback {
                RenameFeedback::Saved => (
                    Key::CollabSurfacesWorkspaceNameSaved.t(locale),
                    palette.text_secondary,
                ),
                RenameFeedback::Failed => (
                    Key::CollabSurfacesWorkspaceNameSaveFailed.t(locale),
                    palette.danger,
                ),
            };
            div()
                .snapshot(
                    ui::snap_id!("desktop.settings.preference.name_feedback"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(text)
                .text_size(px(12.0))
                .text_color(color)
                .child(text)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(Key::SettingsGeneralWorkspaceName.t(locale)),
            )
            .child(line)
            .children(notice)
    }
}
