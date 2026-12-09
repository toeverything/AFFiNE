//! Workspace name editing and workspace avatar presets.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use affine_i18n::Key;
use ui::{
    App, Div, Entity, FontWeight, InteractiveElement, ParentElement, Styled, WeakEntity, Window,
    div, px,
};
use ui_i18n::Locale;

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStop, FocusStops, focus_stop},
    navigation::{action, focused_action},
    text_input::{SettingsTextInput, keyed_input},
};
use crate::{DesktopFlexExt, DesktopPalette, DesktopShellView, DesktopWorkspace, WorkspaceKind};

const NAME_MAX_UTF16: usize = 64;
const NAME: &str = "desktop.settings.preference.workspace_name";
const SAVE: &str = "desktop.settings.preference.save_name";
const AVATAR: &str = "desktop.settings.preference.avatar";
const DEFAULT_AVATAR: &str = "desktop.settings.preference.avatar.default";
const CANCEL_AVATAR: &str = "desktop.settings.preference.avatar.cancel";
const COLORS: [(&str, &str, u32); 6] = [
    ("desktop.settings.preference.avatar.blue", "Blue", 0x2659b9),
    (
        "desktop.settings.preference.avatar.green",
        "Green",
        0x246949,
    ),
    (
        "desktop.settings.preference.avatar.violet",
        "Violet",
        0x6b40ad,
    ),
    (
        "desktop.settings.preference.avatar.orange",
        "Orange",
        0x9f470c,
    ),
    ("desktop.settings.preference.avatar.pink", "Pink", 0x9e3767),
    (
        "desktop.settings.preference.avatar.slate",
        "Slate",
        0x465b70,
    ),
];

#[derive(Default)]
struct AvatarPreferences {
    chosen: BTreeMap<(Option<std::path::PathBuf>, String), Option<usize>>,
}
impl ui::Global for AvatarPreferences {}

pub(super) struct AvatarPicker {
    pub(super) workspace_id: String,
    trigger: FocusStop,
}

pub(super) fn avatar_picker(window: &mut Window, app: &mut App) -> Entity<Option<AvatarPicker>> {
    window.use_keyed_state("desktop.settings.avatar_picker", app, |_, _| None)
}

pub(super) fn close_avatar_picker(
    picker: &Entity<Option<AvatarPicker>>,
    window: &mut Window,
    app: &mut App,
) -> bool {
    let closed = picker.update(app, |open, cx| {
        let closed = open.take();
        if closed.is_some() {
            cx.notify();
        }
        closed
    });
    if let Some(closed) = closed {
        closed.trigger.reveal(window);
        window.focus(&closed.trigger.handle, app);
        true
    } else {
        false
    }
}

pub(super) fn initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map_or_else(|| "?".into(), |ch| ch.to_uppercase().collect())
}

pub(crate) struct WorkspaceAvatar {
    name: String,
    letter: String,
    preset: Option<usize>,
}

impl WorkspaceAvatar {
    pub(crate) fn preset_color(&self) -> Option<ui::Hsla> {
        self.preset
            .and_then(|preset| COLORS.get(preset).map(|(_, _, rgb)| ui::rgb(*rgb).into()))
    }

    pub(crate) fn render(&self, size: f32, radius: f32, palette: DesktopPalette) -> Div {
        if let Some(color) = self.preset_color() {
            return div()
                .size(px(size))
                .flex_shrink(0.0)
                .rounded(px(radius))
                .bg(color)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(if size >= 40.0 { 22.0 } else { 12.0 }))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ui::white())
                .child(self.letter.clone());
        }
        // Matches JS 0.27.5 ColorfulFallback three-stop blurred gradient.
        ui_kit::render_colorful_avatar(
            &self.name,
            size,
            radius,
            palette.bg_canvas.l < 0.5,
            palette.bg_pill,
        )
    }
}

pub(crate) fn workspace_avatar_for_id(
    workspace_id: &str,
    workspace_name: &str,
    prefs_path: Option<&std::path::Path>,
    app: &mut App,
) -> WorkspaceAvatar {
    #[cfg(target_arch = "wasm32")]
    let _ = prefs_path;
    let prefs = app.default_global::<AvatarPreferences>();
    let preset = if let Some(&preset) = prefs.chosen.iter().find_map(|((path, id), preset)| {
        (path.as_deref() == prefs_path && id == workspace_id).then_some(preset)
    }) {
        preset
    } else {
        let preset = {
            #[cfg(not(target_arch = "wasm32"))]
            {
                prefs_path
                    .and_then(|path| {
                        read_avatar_prefs(&path.with_extension("workspace-avatars.json"))
                            .remove(workspace_id)
                    })
                    .filter(|&value| value < COLORS.len())
            }
            #[cfg(target_arch = "wasm32")]
            {
                crate::wasm_entry::web_local_storage_get(&avatar_key(workspace_id))
                    .and_then(|value| value.parse::<usize>().ok())
                    .filter(|&value| value < COLORS.len())
            }
        };
        prefs.chosen.insert(
            (
                prefs_path.map(std::path::Path::to_path_buf),
                workspace_id.to_owned(),
            ),
            preset,
        );
        preset
    };
    WorkspaceAvatar {
        name: workspace_name.to_owned(),
        letter: initial(workspace_name),
        preset,
    }
}

pub(super) fn workspace_avatar(
    workspace: &DesktopWorkspace,
    shell: &Entity<DesktopShellView>,
    app: &mut App,
) -> WorkspaceAvatar {
    #[cfg(not(target_arch = "wasm32"))]
    let prefs_path = shell.read(app).state().prefs_path.clone();
    #[cfg(target_arch = "wasm32")]
    let prefs_path: Option<std::path::PathBuf> = None;
    let _ = shell;
    workspace_avatar_for_id(&workspace.id, &workspace.name, prefs_path.as_deref(), app)
}

#[cfg(target_arch = "wasm32")]
fn avatar_key(workspace_id: &str) -> String {
    format!("affine.desktop.workspace-avatar.{workspace_id}")
}

#[cfg(not(target_arch = "wasm32"))]
fn read_avatar_prefs_strict(path: &std::path::Path) -> anyhow::Result<BTreeMap<String, usize>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(err) => return Err(err.into()),
    };
    Ok(serde_json::from_slice(&bytes).unwrap_or_default())
}

#[cfg(not(target_arch = "wasm32"))]
fn read_avatar_prefs(path: &std::path::Path) -> BTreeMap<String, usize> {
    read_avatar_prefs_strict(path).unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
fn save_avatar_preset(path: &std::path::Path, id: &str, index: usize) -> anyhow::Result<()> {
    use std::io::Write as _;

    let mut prefs = read_avatar_prefs_strict(path)?;
    prefs.insert(id.to_owned(), index);
    let bytes = serde_json::to_vec(&prefs)?;
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    super::file_save::replace_file(path, |file| file.write_all(&bytes))?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn clear_avatar_preset(path: &std::path::Path, id: &str) -> anyhow::Result<()> {
    use std::io::Write as _;

    let mut prefs = read_avatar_prefs_strict(path)?;
    if prefs.remove(id).is_none() {
        return Ok(());
    }
    if prefs.is_empty() {
        match std::fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        }
    }
    let bytes = serde_json::to_vec(&prefs)?;
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    super::file_save::replace_file(path, |file| file.write_all(&bytes))?;
    Ok(())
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

pub(super) fn workspace_owner(shell: &DesktopShellView) -> Option<bool> {
    let (scope, remote, _, _) = shell.active_cloud_workspace()?;
    if shell.cloud.access(&scope) != affine_client::AccountAccess::Active
        || shell.collab.members.workspace.as_ref() != Some(&(scope, remote))
    {
        return None;
    }
    shell
        .collab
        .members
        .capabilities()
        .map(|caps| caps.is_owner)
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
                    panel.workspace.as_ref() != Some(&(scope, remote))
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
        let workspace = self
            .shell
            .read(app)
            .state()
            .store
            .active_workspace()
            .clone();
        let can_edit = can_edit_profile(self.shell.read(app), &workspace.id);
        let palette = self.palette;
        let avatar = workspace_avatar(&workspace, &self.shell, app);
        let picker = avatar_picker(window, app);
        let picker_open = can_edit
            && picker
                .read(app)
                .as_ref()
                .is_some_and(|open| open.workspace_id == workspace.id);
        let portrait = avatar.render(56.0, 8.0, palette);
        let toggle = if can_edit {
            let picker = picker.clone();
            let id = workspace.id.clone();
            let stop = focus_stop(AVATAR, stops, window, app);
            let trigger = stop.clone();
            div().child(
                focused_action(AVATAR, palette, stop, window, move |_, app| {
                    picker.update(app, |open, cx| {
                        *open = if open.as_ref().is_some_and(|open| open.workspace_id == id) {
                            None
                        } else {
                            Some(AvatarPicker {
                                workspace_id: id.clone(),
                                trigger: trigger.clone(),
                            })
                        };
                        cx.notify();
                    });
                })
                .snapshot_text(
                    Key::CollabSurfacesChangeWorkspaceAvatar.t(self
                        .shell
                        .read(app)
                        .state()
                        .locale()),
                )
                .child(portrait),
            )
        } else {
            div().child(portrait)
        };
        let profile = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(16.0))
            .child(toggle)
            .child(self.workspace_name(&workspace, can_edit, locale, stops, window, app));
        let mut container = div().flex().flex_col().gap(px(8.0)).child(profile);
        if picker_open {
            let mut options = div().flex().flex_wrap().gap(px(6.0));
            for (index, (id, label, _)) in COLORS.iter().copied().enumerate() {
                let picker = picker.clone();
                let shell = self.shell.downgrade();
                let workspace_id = workspace.id.clone();
                let preset = WorkspaceAvatar {
                    name: workspace.name.clone(),
                    letter: avatar.letter.clone(),
                    preset: Some(index),
                };
                options = options.child(
                    action(id, palette, stops, window, app, move |window, app| {
                        if matches!(
                            shell.read_with(app, |shell, _| can_edit_profile(shell, &workspace_id)),
                            Ok(true)
                        ) {
                            #[cfg(not(target_arch = "wasm32"))]
                            let prefs_path = shell
                                .read_with(app, |shell, _| shell.state().prefs_path.clone())
                                .ok()
                                .flatten();
                            #[cfg(target_arch = "wasm32")]
                            let prefs_path: Option<std::path::PathBuf> = None;
                            #[cfg(not(target_arch = "wasm32"))]
                            if let Some(ref path) = prefs_path
                                && save_avatar_preset(
                                    &path.with_extension("workspace-avatars.json"),
                                    &workspace_id,
                                    index,
                                )
                                .is_err()
                            {
                                return;
                            }
                            app.default_global::<AvatarPreferences>()
                                .chosen
                                .insert((prefs_path, workspace_id.clone()), Some(index));
                            #[cfg(target_arch = "wasm32")]
                            crate::wasm_entry::web_local_storage_set(
                                &avatar_key(&workspace_id),
                                &index.to_string(),
                            );
                            let _ = shell.update(app, |_, cx| cx.notify());
                        }
                        close_avatar_picker(&picker, window, app);
                    })
                    .px(px(6.0))
                    .py(px(4.0))
                    .gap(px(6.0))
                    .bg(if Some(index) == avatar.preset {
                        palette.hover_color
                    } else {
                        ui::transparent_black()
                    })
                    .child(preset.render(20.0, 4.0, palette))
                    .child(label),
                );
            }
            let default_preview = WorkspaceAvatar {
                name: workspace.name.clone(),
                letter: avatar.letter.clone(),
                preset: None,
            };
            let default_picker = picker.clone();
            let default_shell = self.shell.downgrade();
            let default_workspace_id = workspace.id.clone();
            options = options.child(
                action(
                    DEFAULT_AVATAR,
                    palette,
                    stops,
                    window,
                    app,
                    move |window, app| {
                        if matches!(
                            default_shell.read_with(app, |shell, _| {
                                can_edit_profile(shell, &default_workspace_id)
                            }),
                            Ok(true)
                        ) {
                            #[cfg(not(target_arch = "wasm32"))]
                            let prefs_path = default_shell
                                .read_with(app, |shell, _| shell.state().prefs_path.clone())
                                .ok()
                                .flatten();
                            #[cfg(target_arch = "wasm32")]
                            let prefs_path: Option<std::path::PathBuf> = None;
                            #[cfg(not(target_arch = "wasm32"))]
                            if let Some(ref path) = prefs_path
                                && clear_avatar_preset(
                                    &path.with_extension("workspace-avatars.json"),
                                    &default_workspace_id,
                                )
                                .is_err()
                            {
                                return;
                            }
                            app.default_global::<AvatarPreferences>()
                                .chosen
                                .insert((prefs_path, default_workspace_id.clone()), None);
                            #[cfg(target_arch = "wasm32")]
                            {
                                crate::wasm_entry::web_local_storage_remove(&avatar_key(
                                    &default_workspace_id,
                                ));
                            }
                            let _ = default_shell.update(app, |_, cx| cx.notify());
                        }
                        close_avatar_picker(&default_picker, window, app);
                    },
                )
                .px(px(6.0))
                .py(px(4.0))
                .gap(px(6.0))
                .bg(if avatar.preset.is_none() {
                    palette.hover_color
                } else {
                    ui::transparent_black()
                })
                .child(default_preview.render(20.0, 4.0, palette))
                .child("Default"),
            );
            container = container.child(
                options.child(
                    action(
                        CANCEL_AVATAR,
                        palette,
                        stops,
                        window,
                        app,
                        move |window, app| {
                            close_avatar_picker(&picker, window, app);
                        },
                    )
                    .px(px(8.0))
                    .h(px(30.0))
                    .child(Key::SettingsGeneralCancel.t(locale)),
                ),
            );
        }
        container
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
                    Some(MODAL_ID),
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

#[cfg(test)]
mod tests {
    use super::*;
    use ui::{Application, HeadlessPlatform};

    #[test]
    fn workspace_avatar_for_id_isolates_none_and_distinct_prefs_paths() {
        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let dir = std::env::temp_dir().join(format!("affine-avatar-isolation-{nonce:x}"));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path_a = dir.join("a.json");
        let path_b = dir.join("b.json");
        let ws_id = "shared-workspace-id";
        let disk_preset_a = 1;
        save_avatar_preset(
            &path_a.with_extension("workspace-avatars.json"),
            ws_id,
            disk_preset_a,
        )
        .expect("save preset a");

        let platform = HeadlessPlatform::new(320, 200, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        app.update(|cx| {
            let mem = workspace_avatar_for_id(ws_id, "Demo", None, cx);
            assert_eq!(
                mem.preset, None,
                "prefs_path == None must never read disk and defaults to colorful fallback"
            );
            let a = workspace_avatar_for_id(ws_id, "Demo", Some(&path_a), cx);
            assert_eq!(a.preset, Some(disk_preset_a));
            let b = workspace_avatar_for_id(ws_id, "Demo", Some(&path_b), cx);
            assert_eq!(b.preset, None);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_avatar_preset_removes_key_and_deletes_empty_file_across_sessions() {
        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let dir = std::env::temp_dir().join(format!("affine-avatar-clear-{nonce:x}"));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let prefs_path = dir.join("prefs.json");
        let avatar_path = prefs_path.with_extension("workspace-avatars.json");

        save_avatar_preset(&avatar_path, "ws-a", 1).expect("save ws-a");
        save_avatar_preset(&avatar_path, "ws-b", 3).expect("save ws-b");
        assert_eq!(read_avatar_prefs(&avatar_path).get("ws-a"), Some(&1));
        assert_eq!(read_avatar_prefs(&avatar_path).get("ws-b"), Some(&3));

        clear_avatar_preset(&avatar_path, "ws-a").expect("clear ws-a");
        assert!(avatar_path.exists());
        assert_eq!(read_avatar_prefs(&avatar_path).get("ws-a"), None);
        assert_eq!(read_avatar_prefs(&avatar_path).get("ws-b"), Some(&3));

        let app_a =
            Application::with_platform(HeadlessPlatform::new(320, 200, 1.0)).run_embedded(|_| {});
        app_a.update(|cx| {
            assert_eq!(
                workspace_avatar_for_id("ws-a", "Alpha", Some(&prefs_path), cx).preset,
                None
            );
            assert_eq!(
                workspace_avatar_for_id("ws-b", "Beta", Some(&prefs_path), cx).preset,
                Some(3)
            );
        });

        clear_avatar_preset(&avatar_path, "ws-b").expect("clear ws-b");
        assert!(
            !avatar_path.exists(),
            "clearing the last saved preset must remove the empty json file"
        );
        let app_b =
            Application::with_platform(HeadlessPlatform::new(320, 200, 1.0)).run_embedded(|_| {});
        app_b.update(|cx| {
            assert_eq!(
                workspace_avatar_for_id("ws-b", "Beta", Some(&prefs_path), cx).preset,
                None
            );
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_avatar_preset_propagates_non_not_found_errors_and_preserves_state() {
        use crate::settings_modal::{Page, tests::Session};
        use ui_tokens::ThemeMode;

        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let dir = std::env::temp_dir().join(format!("affine-avatar-clear-err-{nonce:x}"));
        std::fs::create_dir_all(&dir).expect("temp dir");

        // Missing file (`NotFound`) is treated as an empty map and succeeds.
        let missing = dir.join("missing.workspace-avatars.json");
        assert!(clear_avatar_preset(&missing, "ws-a").is_ok());

        // Corrupt JSON is treated as an empty map (matching startup reads), so clearing succeeds
        // and saving cleanly rebuilds a valid JSON file.
        let corrupt = dir.join("corrupt.workspace-avatars.json");
        std::fs::write(&corrupt, b"{not valid json").expect("write corrupt");
        assert!(clear_avatar_preset(&corrupt, "ws-a").is_ok());
        save_avatar_preset(&corrupt, "ws-a", 2).expect("save rebuilds corrupt file");
        assert_eq!(read_avatar_prefs(&corrupt).get("ws-a"), Some(&2));

        // Non-NotFound IO error (directory at file path) must return Err on both write paths.
        let unreadable_dir = dir.join("dir.workspace-avatars.json");
        std::fs::create_dir_all(&unreadable_dir).expect("create dir");
        assert!(clear_avatar_preset(&unreadable_dir, "ws-a").is_err());
        assert!(save_avatar_preset(&unreadable_dir, "ws-a", 1).is_err());

        // Clicking Default in the settings UI:
        // 1) on a real IO error (directory at file path), must preserve the in-memory preset;
        // 2) on corrupt JSON, must succeed and reset the in-memory preset to None.
        let prefs_path = dir.join("ui.json");
        let avatar_path = prefs_path.with_extension("workspace-avatars.json");
        let session = Session::new(1280, 800, ThemeMode::Light);
        let ws_id = session.shell(|view, _, cx| {
            let ws_id = view.state.store.active_workspace().id.clone();
            save_avatar_preset(&avatar_path, &ws_id, 1).expect("save preset");
            view.state.prefs_path = Some(prefs_path.clone());
            cx.notify();
            ws_id
        });
        session.window.request_frame();
        session.click(Page::Preference.id());
        session.click(AVATAR);
        // Replace file with a directory to trigger a real IO error on Default click.
        std::fs::remove_file(&avatar_path).expect("remove avatar file");
        std::fs::create_dir_all(&avatar_path).expect("replace with dir");
        session.click(DEFAULT_AVATAR);
        session.shell(|_, _, cx| {
            assert_eq!(
                workspace_avatar_for_id(&ws_id, "Local", Some(&prefs_path), cx).preset,
                Some(1),
                "real IO error on disk clear must not overwrite in-memory preset"
            );
        });

        // Replace directory with corrupt JSON: Default click must recover cleanly and reset.
        std::fs::remove_dir_all(&avatar_path).expect("remove dir");
        std::fs::write(&avatar_path, b"{corrupt").expect("write corrupt avatar file");
        session.click(DEFAULT_AVATAR);
        session.shell(|_, _, cx| {
            assert_eq!(
                workspace_avatar_for_id(&ws_id, "Local", Some(&prefs_path), cx).preset,
                None,
                "corrupt JSON on disk clear must recover cleanly and reset in-memory preset"
            );
        });

        let _ = std::fs::remove_dir_all(&dir);
    }
}
