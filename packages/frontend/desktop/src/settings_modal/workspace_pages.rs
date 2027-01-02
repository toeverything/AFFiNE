//! Workspace preference, template, backup export, and deletion pages for `SettingsModal`.

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use ui::{
    App, Div, Entity, FocusHandle, FontWeight, InteractiveElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{
    MODAL_ID, SettingsModal,
    account_security::retry_button,
    controls::{FocusStops, control_row, description_text, focus_stop, section},
    navigation::bind_action,
    notifications_page::error_line,
    template_picker::{TemplateTarget, menu_state, template_selector, toggle_switch},
};
use crate::{
    DesktopFlexExt,
    cloud::view::action_button,
    confirm_modal::{ConfirmFocus, OverlayScroll},
    workbench::DesktopShellView,
};

const JOURNAL_TEMPLATE_ID: &str = "desktop.settings.preference.journal_template";
const PAGE_TEMPLATE_TOGGLE_ID: &str = "desktop.settings.preference.page_template_toggle";
const PAGE_TEMPLATE_ID: &str = "desktop.settings.preference.page_template";
const ENABLE_CLOUD_PREF_PANEL_ID: &str = "desktop.settings.preference.enable_cloud_panel";
const ENABLE_CLOUD_PREF_ID: &str = "desktop.settings.preference.enable_cloud";
const RESET_SYNC_ID: &str = "desktop.settings.preference.reset_sync";
const DELETE_WORKSPACE_ID: &str = "desktop.settings.preference.delete_workspace";
const LEAVE_WORKSPACE_ID: &str = "desktop.settings.preference.leave_workspace";
const WORKSPACE_ROLE_PENDING_ID: &str = "desktop.settings.preference.workspace_access_loading";
const WORKSPACE_ROLE_RETRY_ID: &str = "desktop.settings.preference.workspace_access.retry";

pub(super) struct DeleteWorkspacePrompt {
    pub(super) open: bool,
    pub(super) leave: bool,
    pub(super) target_ws_id: Option<String>,
    pub(super) deleting: bool,
    pub(super) open_seq: u64,
    pub(super) needs_focus: Cell<bool>,
    pub(super) focus: FocusHandle,
    pub(super) buttons: ConfirmFocus,
    pub(super) scroll: OverlayScroll,
    pub(super) opener: Option<FocusHandle>,
}

impl DeleteWorkspacePrompt {
    pub(super) fn keyed(window: &mut Window, app: &mut App) -> Entity<Self> {
        window.use_keyed_state("desktop.settings.delete_workspace.prompt", app, |_, cx| {
            Self {
                open: false,
                leave: false,
                target_ws_id: None,
                deleting: false,
                open_seq: 0,
                needs_focus: Cell::new(false),
                focus: cx.focus_handle(),
                buttons: ConfirmFocus::new(cx),
                scroll: OverlayScroll::default(),
                opener: None,
            }
        })
    }

    fn open_with(
        prompt: &Entity<Self>,
        writable: bool,
        leave: bool,
        target_ws_id: String,
        opener: FocusHandle,
        window: &mut Window,
        app: &mut App,
    ) {
        let initial = prompt.update(app, |state, cx| {
            state.open = true;
            state.leave = leave;
            state.target_ws_id = Some(target_ws_id);
            state.deleting = false;
            state.open_seq = state.open_seq.wrapping_add(1);
            state.needs_focus.set(true);
            state.opener = Some(opener);
            state.scroll = OverlayScroll::default();
            cx.notify();
            state.buttons.initial(writable).clone()
        });
        window.focus(&initial, app);
    }

    pub(super) fn close(prompt: &Entity<Self>, window: &mut Window, app: &mut App) {
        if !prompt.read(app).deleting {
            Self::force_close(prompt, window, app);
        }
    }

    pub(super) fn force_close(prompt: &Entity<Self>, window: &mut Window, app: &mut App) {
        let opener = prompt.update(app, |state, cx| {
            state.open = false;
            state.leave = false;
            state.target_ws_id = None;
            state.deleting = false;
            state.needs_focus.set(false);
            cx.notify();
            state.opener.take()
        });
        if let Some(handle) = opener {
            window.focus(&handle, app);
        }
    }
}

pub(super) fn delete_workspace_prompt_matches(
    shell: &DesktopShellView,
    target_ws_id: Option<&str>,
    leave: bool,
) -> bool {
    let active = shell.state.store.active_workspace();
    if target_ws_id != Some(active.id.as_str()) {
        return false;
    }
    let role_matches = match active.kind {
        crate::WorkspaceKind::Local => !leave,
        crate::WorkspaceKind::Cloud => {
            let expected_owner = !leave;
            super::workspace_profile::workspace_owner(shell) == Some(expected_owner)
        }
    };
    if !role_matches {
        return false;
    }
    if leave {
        !shell.state.store.is_readonly_sqlite()
            && !shell.is_workspace_write_fenced()
            && !shell.is_active_workspace_cloud_access_blocked()
    } else {
        !shell.is_workspace_readonly()
    }
}

impl SettingsModal {
    /// Shared `<EnableCloudPanel />` card (`0.27.5`) for local workspaces on
    /// `Members`, `Preference`, and `Storage`.
    ///
    /// `Storage` gets its `24px` section gap from the page column layout
    /// (`pages.rs:356`), and `Preference` gets its `24px` row gap from
    /// `section` (`controls.rs:332,365`), so `0.27.5`'s `marginTop: 24px`
    /// stays on the `Members` call site to avoid double vertical spacing.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn enable_cloud_panel(
        &self,
        panel_id: &'static str,
        button_id: &'static str,
        workspace_id: String,
        workspace_name: &str,
        storage: super::WorkspaceStorage,
        title_override: Option<&'static str>,
        readonly: bool,
        locale: Locale,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let enable_cloud = Key::ShellWorkbenchEnableCloud.t(locale);
        let desc = Key::SettingsCloudEnableCloudHint.t(locale);
        let title = match title_override {
            Some(title) => title.to_owned(),
            None => match storage {
                super::WorkspaceStorage::Memory => {
                    affine_i18n::settings_storage_memory_title(locale, &workspace_name)
                }
                _ => affine_i18n::desktop_menu_local_workspace_title(locale, &workspace_name),
            },
        };
        let panel = div()
            .snapshot(ui::snap_id!("{panel_id}"), Some(ui::snap_id!("{MODAL_ID}")))
            .snapshot_text(format!("{title}\n{desc}"))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.0))
            .w_full()
            .p(px(10.0))
            .rounded(px(8.0))
            .bg(palette.bg_surface)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(desc),
            );
        if readonly {
            panel
        } else {
            let stop = focus_stop(button_id, stops, window, app);
            let button = action_button(button_id, enable_cloud, palette, true, false)
                .focus_visible(move |s| s.border_color(palette.text_primary))
                .snapshot(
                    ui::snap_id!("{button_id}"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(enable_cloud)
                .mt(px(4.0));
            let shell = self.shell.downgrade();
            panel.child(bind_action(button, stop, window, move |_, app| {
                let _ = shell.update(app, |view, cx| {
                    if view.state().store.active_workspace().id == workspace_id
                        && !view.is_workspace_readonly()
                    {
                        view.open_enable_cloud(cx);
                    }
                });
            }))
        }
    }

    pub(super) fn workspace_preference_sections(
        &self,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let shell_read = self.shell.read(app);
        let state = shell_read.state();
        let ws_meta = state.store.active_workspace().clone();
        let storage = super::WorkspaceStorage::of(shell_read);
        let can_reset_sync = shell_read.can_reset_active_workspace_sync();
        let readonly = state.store.is_readonly_sqlite();
        let workspace_readonly = shell_read.is_workspace_readonly();
        let leave_blocked = readonly
            || shell_read.is_workspace_write_fenced()
            || shell_read.is_active_workspace_cloud_access_blocked();
        let templates_readonly = !shell_read.can_edit_user_workspace_prefs();
        let mode = state.theme;
        let palette = self.palette;
        let locale = state.locale();
        let template_settings = state.store.template_settings();
        let cloud_owner = (ws_meta.kind == crate::WorkspaceKind::Cloud)
            .then(|| super::workspace_profile::workspace_owner(shell_read));
        let labels = super::workspace_labels::render(shell_read, palette);
        let profile_row = self.workspace_profile(locale, stops, window, app);
        let mut info_rows = vec![profile_row];
        info_rows.extend(labels);
        if ws_meta.kind == crate::WorkspaceKind::Local
            && !matches!(
                storage,
                super::WorkspaceStorage::Backup | super::WorkspaceStorage::Server
            )
        {
            info_rows.push(self.enable_cloud_panel(
                ENABLE_CLOUD_PREF_PANEL_ID,
                ENABLE_CLOUD_PREF_ID,
                ws_meta.id.clone(),
                &ws_meta.name,
                storage,
                None,
                readonly,
                locale,
                stops,
                window,
                app,
            ));
        }
        let info_section = section(
            Some(Key::SettingsGeneralInfoSection.t(locale)),
            info_rows,
            palette,
        );

        let tpl_menu = menu_state(window, app);
        let journal_picker = template_selector(
            JOURNAL_TEMPLATE_ID,
            TemplateTarget::Journal,
            template_settings.journal_template_id.as_deref(),
            templates_readonly,
            locale,
            &tpl_menu,
            &self.shell,
            palette,
            mode,
            stops,
            window,
            app,
        );
        let page_toggle = toggle_switch(
            PAGE_TEMPLATE_TOGGLE_ID,
            template_settings.enable_page_template,
            templates_readonly,
            mode,
            stops,
            window,
            app,
            {
                let shell = self.shell.downgrade();
                Rc::new(move |next, app| {
                    let _ = shell.update(app, |view, cx| {
                        if !view.can_edit_user_workspace_prefs() {
                            return;
                        }
                        let mut current = view.state.store.template_settings();
                        current.enable_page_template = next;
                        if view.state.store.set_template_settings(current) {
                            view.flush_persistence();
                            cx.notify();
                        }
                    });
                })
            },
        );
        let mut template_rows = vec![
            control_row(
                Key::SettingsGeneralJournalTemplate.t(locale),
                Key::SettingsGeneralJournalTemplateDesc.t(locale),
                journal_picker,
                stacked,
                palette,
            ),
            control_row(
                Key::SettingsGeneralPageTemplate.t(locale),
                Key::SettingsGeneralPageTemplateDesc.t(locale),
                page_toggle,
                stacked,
                palette,
            ),
        ];
        if template_settings.enable_page_template {
            let page_picker = template_selector(
                PAGE_TEMPLATE_ID,
                TemplateTarget::Page,
                template_settings.page_template_id.as_deref(),
                templates_readonly,
                locale,
                &tpl_menu,
                &self.shell,
                palette,
                mode,
                stops,
                window,
                app,
            );
            template_rows.push(control_row(
                Key::SettingsGeneralSelectPageTemplate.t(locale),
                "",
                page_picker,
                stacked,
                palette,
            ));
        }
        let template_section = section(
            Some(Key::SettingsGeneralTemplateSection.t(locale)),
            template_rows,
            palette,
        );

        let (storage, sharing) = match cloud_owner {
            Some(owner) => self.workspace_cloud_sections(
                locale,
                owner == Some(true),
                stacked,
                stops,
                window,
                app,
            ),
            None => (None, None),
        };
        let role_failed = cloud_owner == Some(None) && {
            let members = &self.shell.read(app).collab.members;
            !members.is_busy() && members.error().is_some()
        };
        let (danger_id, danger_label, danger_desc, danger_fg, role_pending, is_non_owner_cloud) =
            match cloud_owner {
                Some(None) => (
                    WORKSPACE_ROLE_PENDING_ID,
                    Key::SettingsCloudCheckingRole.t(locale),
                    Key::SettingsCloudCheckingRoleDesc.t(locale),
                    palette.text_secondary,
                    true,
                    false,
                ),
                Some(Some(false)) => (
                    LEAVE_WORKSPACE_ID,
                    Key::SettingsCloudLeaveWorkspace.t(locale),
                    Key::SettingsCloudLeaveWorkspaceDesc.t(locale),
                    palette.danger,
                    false,
                    true,
                ),
                None | Some(Some(true)) => (
                    DELETE_WORKSPACE_ID,
                    Key::SettingsGeneralDeleteWorkspace.t(locale),
                    Key::SettingsGeneralDeleteWorkspaceDesc.t(locale),
                    palette.danger,
                    false,
                    false,
                ),
            };
        let danger_readonly = if is_non_owner_cloud {
            leave_blocked
        } else {
            workspace_readonly
        };
        let delete_row = if danger_readonly || role_pending {
            div()
                .id(danger_id)
                .snapshot(
                    ui::snap_id!("{danger_id}"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .opacity(0.45)
                .cursor(ui::CursorStyle::Arrow)
        } else {
            let prompt = DeleteWorkspacePrompt::keyed(window, app);
            let stop = focus_stop(danger_id, stops, window, app);
            let focused = stop.handle.is_focused(window);
            let keyboard = window.last_input_was_keyboard();
            let click_focus = stop.handle.clone();
            let click_prompt = prompt.clone();
            let click_opener = stop.handle.clone();
            let click_ws_id = ws_meta.id.clone();
            let key_prompt = prompt.clone();
            let key_stop = stop.clone();
            let key_ws_id = ws_meta.id.clone();
            div()
                .id(danger_id)
                .snapshot(
                    ui::snap_id!("{danger_id}"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_focused(focused)
                .track_focus(&stop.handle)
                .relative()
                .border_1()
                .border_color(if focused && keyboard {
                    palette.accent
                } else {
                    ui::transparent_black()
                })
                .hover(move |s| s.bg(palette.hover_overlay))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, app| {
                    window.focus(&click_focus, app);
                })
                .on_click(move |_, window, app| {
                    DeleteWorkspacePrompt::open_with(
                        &click_prompt,
                        true,
                        is_non_owner_cloud,
                        click_ws_id.clone(),
                        click_opener.clone(),
                        window,
                        app,
                    );
                })
                .on_key_down(move |event, window, app| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !event.keystroke.modifiers.modified()
                    {
                        key_stop.reveal(window);
                        DeleteWorkspacePrompt::open_with(
                            &key_prompt,
                            true,
                            is_non_owner_cloud,
                            key_ws_id.clone(),
                            key_stop.handle.clone(),
                            window,
                            app,
                        );
                        window.prevent_default();
                        app.stop_propagation();
                    }
                })
                .child(stop.probe())
        }
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .mx(px(-8.0))
        .px(px(8.0))
        .py(px(10.0))
        .rounded(px(8.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(danger_fg)
                        .child(danger_label),
                )
                .child(description_text(danger_desc, palette)),
        )
        .child(
            svg()
                .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                .size(px(16.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary),
        );

        let mut action_rows = vec![if role_failed {
            let shell = self.shell.downgrade();
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .p(px(10.0))
                .child(error_line(
                    ui::snap_id!("desktop.settings.preference.workspace_access.error"),
                    Key::SettingsCloudRoleFailed.t(locale),
                    palette,
                ))
                .child(retry_button(
                    WORKSPACE_ROLE_RETRY_ID,
                    Key::SettingsCloudRetry.t(locale),
                    palette,
                    stops,
                    window,
                    app,
                    move |app| {
                        let _ = shell.update(app, |view, cx| view.load_workspace_members(true, cx));
                    },
                ))
        } else {
            div().child(delete_row)
        }];
        if can_reset_sync {
            let stop = focus_stop(RESET_SYNC_ID, stops, window, app);
            let focused = stop.handle.is_focused(window);
            let keyboard = window.last_input_was_keyboard();
            let click_focus = stop.handle.clone();
            let click_shell = self.shell.downgrade();
            let key_shell = self.shell.downgrade();
            let key_stop = stop.clone();
            let reset_row = div()
                .id(RESET_SYNC_ID)
                .snapshot(
                    ui::snap_id!("{RESET_SYNC_ID}"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_focused(focused)
                .track_focus(&stop.handle)
                .relative()
                .border_1()
                .border_color(if focused && keyboard {
                    palette.accent
                } else {
                    ui::transparent_black()
                })
                .hover(move |s| s.bg(palette.hover_overlay))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, app| {
                    window.focus(&click_focus, app);
                })
                .on_click(move |_, _, app| {
                    let _ = click_shell.update(app, |view, cx| {
                        view.reset_active_workspace_sync(cx);
                    });
                })
                .on_key_down(move |event, window, app| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !event.keystroke.modifiers.modified()
                    {
                        key_stop.reveal(window);
                        let _ = key_shell.update(app, |view, cx| {
                            view.reset_active_workspace_sync(cx);
                        });
                        window.prevent_default();
                        app.stop_propagation();
                    }
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .mx(px(-8.0))
                .px(px(8.0))
                .py(px(10.0))
                .rounded(px(8.0))
                .child(stop.probe())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w_0()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_secondary)
                                .child(Key::SettingsCloudResetSync.t(locale)),
                        )
                        .child(description_text(
                            Key::SettingsCloudResetSyncDesc.t(locale),
                            palette,
                        )),
                )
                .child(
                    svg()
                        .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                        .size(px(16.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_secondary),
                );
            action_rows.push(div().child(reset_row));
        }

        let mut sections = vec![info_section, template_section];
        sections.extend(sharing);
        sections.push(section(None, action_rows, palette));
        sections.extend(storage);
        sections
    }
}

pub(super) fn confirm_delete_or_leave(
    prompt: &Entity<DeleteWorkspacePrompt>,
    selection: &Entity<super::pages::Page>,
    shell: &Entity<DesktopShellView>,
    is_leave: bool,
    window: &mut Window,
    app: &mut App,
) {
    let (deleting, target_ws_id, prompt_leave) = {
        let state = prompt.read(app);
        (state.deleting, state.target_ws_id.clone(), state.leave)
    };
    if deleting {
        return;
    }
    if prompt_leave != is_leave
        || !delete_workspace_prompt_matches(shell.read(app), target_ws_id.as_deref(), is_leave)
    {
        DeleteWorkspacePrompt::force_close(prompt, window, app);
        return;
    }
    if is_leave {
        DeleteWorkspacePrompt::force_close(prompt, window, app);
        shell.update(app, |view, cx| {
            view.request_leave_workspace(cx);
        });
        selection.update(app, |page, cx| {
            *page = super::pages::Page::Members;
            cx.notify();
        });
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(pending) = shell.update(app, |view, cx| view.start_async_local_workspace_delete(cx))
    {
        match pending {
            Ok((target_ws_id, snapshot, port)) => {
                prompt.update(app, |modal, cx| {
                    modal.deleting = true;
                    cx.notify();
                });
                let (prompt_weak, shell_weak) = (prompt.downgrade(), shell.downgrade());
                window
                    .spawn(app, async move |cx| {
                        let result = port.archive_local_workspace(snapshot).await;
                        let _ = cx.update(|window, app| {
                            if let Some(prompt) = prompt_weak.upgrade() {
                                DeleteWorkspacePrompt::force_close(&prompt, window, app);
                            }
                            let _ = shell_weak.update(app, |view, cx| match result {
                                Ok(()) => {
                                    if view.finish_delete_workspace_by_id(&target_ws_id, cx) {
                                        view.notify_workspace_removed(cx);
                                        view.dismiss_modal(window, cx);
                                    } else {
                                        view.notify_workspace_remove_failed(cx);
                                    }
                                }
                                Err(err) => {
                                    view.state.store.record_archive_error(format!("{err:#}"));
                                    view.notify_workspace_remove_failed(cx);
                                    cx.notify();
                                }
                            });
                        });
                    })
                    .detach();
            }
            Err(()) => {
                DeleteWorkspacePrompt::force_close(prompt, window, app);
                let _ = shell.update(app, |view, cx| {
                    view.notify_workspace_remove_failed(cx);
                });
            }
        }
        return;
    }
    DeleteWorkspacePrompt::force_close(prompt, window, app);
    let deleted = shell.update(app, |view, cx| view.delete_active_workspace(cx));
    if deleted {
        shell.update(app, |view, cx| {
            view.notify_workspace_removed(cx);
            view.dismiss_modal(window, cx);
        });
    } else {
        shell.update(app, |view, cx| {
            view.notify_workspace_remove_failed(cx);
        });
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use ui::AppContext as _;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, editor_host::tests::open_test_shell};

    #[test]
    fn delete_workspace_prompt_closes_without_deleting_after_switch_to_same_name_workspace() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        assert!(state.store.workspaces.len() >= 2);
        let ws_a = state.store.workspaces[0].id.clone();
        let ws_b = state.store.workspaces[1].id.clone();
        state.store.workspaces[0].name = "Shared Name".into();
        state.store.workspaces[1].name = "Shared Name".into();

        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let (shell_entity, prompt, selection, count_before) = app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    let shell_entity = cx.entity();
                    let prompt = cx.new(|cx| DeleteWorkspacePrompt {
                        open: false,
                        leave: false,
                        target_ws_id: None,
                        deleting: false,
                        open_seq: 0,
                        needs_focus: Cell::new(false),
                        focus: cx.focus_handle(),
                        buttons: ConfirmFocus::new(cx),
                        scroll: OverlayScroll::default(),
                        opener: None,
                    });
                    let selection = cx.new(|_| super::super::pages::Page::Preference);
                    let opener = cx.focus_handle();
                    DeleteWorkspacePrompt::open_with(
                        &prompt,
                        true,
                        false,
                        ws_a.clone(),
                        opener,
                        window,
                        cx,
                    );
                    assert!(prompt.read(cx).open);
                    assert_eq!(prompt.read(cx).target_ws_id.as_deref(), Some(ws_a.as_str()));

                    // Switch active workspace to B which has the exact same display name.
                    shell.state.switch_workspace(1);
                    assert_eq!(shell.state.store.active_workspace().id, ws_b);
                    assert!(!delete_workspace_prompt_matches(
                        shell,
                        prompt.read(cx).target_ws_id.as_deref(),
                        false,
                    ));
                    let count_before = shell.state.store.workspaces.len();
                    (shell_entity, prompt, selection, count_before)
                })
                .unwrap()
        });

        // Confirming after the active workspace switched to same-name B must force-close
        // without deleting B.
        app.update(|cx| {
            let any_win: ui::AnyWindowHandle = handle.into();
            cx.update_window(any_win, |_, window, cx| {
                confirm_delete_or_leave(&prompt, &selection, &shell_entity, false, window, cx);
            })
            .unwrap();
            assert!(
                !prompt.read(cx).open,
                "prompt must force-close when target workspace no longer matches active"
            );
            assert!(prompt.read(cx).target_ws_id.is_none());
            let shell_read = shell_entity.read(cx);
            assert_eq!(shell_read.state.store.workspaces.len(), count_before);
            assert_eq!(shell_read.state.store.active_workspace().id, ws_b);
        });
    }
}
