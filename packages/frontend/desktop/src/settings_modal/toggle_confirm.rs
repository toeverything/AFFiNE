//! Contributed `Editor -> General` toggle rows and nested Settings confirmation overlay.

use std::{cell::Cell, rc::Rc};

use ui::{
    AnyElement, App, Div, Entity, FocusHandle, InteractiveElement, KeyDownEvent, Window, div,
};
use ui_tokens::ThemeMode;

use super::{
    controls::{FocusStops, control_row},
    template_picker::toggle_switch_snap_with_opener,
};
use crate::{
    DesktopPalette,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, ConfirmSnapshots,
        OverlayScroll, confirm_key, float_confirm,
    },
    contributions::{SettingsScope, SettingsToggle, SettingsToggleConfirm},
    workbench::DesktopShellView,
};

#[derive(Clone)]
pub(super) struct ToggleConfirmTarget {
    pub(super) id: &'static str,
    pub(super) reg_gen: u64,
    pub(super) scope: SettingsScope,
    pub(super) settings_gen: u64,
    pub(super) old_checked: bool,
    pub(super) next_checked: bool,
    pub(super) copy: SettingsToggleConfirm,
}

pub(super) struct SettingsToggleConfirmPrompt {
    pub(super) target: Option<ToggleConfirmTarget>,
    pub(super) needs_focus: Cell<bool>,
    pub(super) focus: FocusHandle,
    pub(super) buttons: ConfirmFocus,
    pub(super) scroll: OverlayScroll,
    pub(super) opener: Option<FocusHandle>,
}

impl SettingsToggleConfirmPrompt {
    pub(super) fn keyed(window: &mut Window, app: &mut App) -> Entity<Self> {
        window.use_keyed_state("settings-editor-toggle-confirm-prompt", app, |_, cx| Self {
            target: None,
            needs_focus: Cell::new(false),
            focus: cx.focus_handle(),
            buttons: ConfirmFocus::new(cx),
            scroll: OverlayScroll::default(),
            opener: None,
        })
    }

    pub(super) fn open(
        prompt: &Entity<Self>,
        target: ToggleConfirmTarget,
        opener: FocusHandle,
        window: &mut Window,
        app: &mut App,
    ) {
        let initial = prompt.update(app, |state, cx| {
            state.target = Some(target);
            state.needs_focus.set(true);
            state.opener = Some(opener);
            state.scroll = OverlayScroll::default();
            cx.notify();
            state.buttons.initial(true).clone()
        });
        window.focus(&initial, app);
    }

    pub(super) fn close(prompt: &Entity<Self>, window: &mut Window, app: &mut App) {
        if let Some(handle) = prompt.update(app, |state, cx| {
            state.target = None;
            state.needs_focus.set(false);
            cx.notify();
            state.opener.take()
        }) {
            window.focus(&handle, app);
        }
    }

    pub(super) fn clear(prompt: &Entity<Self>, app: &mut App) -> Option<FocusHandle> {
        prompt.update(app, |state, cx| {
            state.target = None;
            state.needs_focus.set(false);
            cx.notify();
            state.opener.take()
        })
    }
}

fn commit_settings_toggle(
    shell: &Entity<DesktopShellView>,
    commit: Rc<dyn Fn(bool, &mut App) -> bool>,
    invalidates_tabs: &'static [&'static str],
    next_checked: bool,
    opener: Option<FocusHandle>,
    window: &mut Window,
    app: &mut App,
) {
    let should_close = commit(next_checked, app);
    if !should_close && let Some(handle) = opener {
        window.focus(&handle, app);
    }
    shell.update(app, |view, cx| {
        if should_close {
            view.dismiss_modal(window, cx);
        }
        view.contributions
            .evict_unmounted_tab_views(invalidates_tabs);
        let _rendering = view.rendering_contributions();
        view.sync_contributions(cx);
        cx.notify();
    });
}

pub(super) fn render_editor_general_toggles(
    shell: &Entity<DesktopShellView>,
    stacked: bool,
    palette: DesktopPalette,
    mode: ThemeMode,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Vec<Div> {
    let (toggles, scope, locale, settings_gen): (Vec<(u64, SettingsToggle)>, _, _, _) = {
        let view = shell.read(app);
        if view.contributions.editor_general_toggles.is_empty() {
            return Vec::new();
        }
        (
            view.contributions.editor_general_toggles.clone(),
            view.settings_scope(),
            view.contributions.locale.clone(),
            view.state.settings_open_gen,
        )
    };
    let prompt = SettingsToggleConfirmPrompt::keyed(window, app);
    let mut rows = Vec::new();
    for (reg_gen, row) in toggles {
        let Some(state) = (row.read)(&scope, locale.clone(), app) else {
            continue;
        };
        let row_id = row.id;
        let checked = state.checked;
        let confirm = state.confirm;
        let commit = row.commit;
        let invalidates_tabs = row.invalidates_tabs;
        let row_scope = scope.clone();
        let row_shell = shell.clone();
        let row_prompt = prompt.clone();
        let control = toggle_switch_snap_with_opener(
            row_id,
            ui::snap_id!("{}", row_id),
            checked,
            false,
            mode,
            stops,
            window,
            app,
            Rc::new(move |next_checked, opener, window, app| {
                if let Some(copy) = confirm.clone() {
                    SettingsToggleConfirmPrompt::open(
                        &row_prompt,
                        ToggleConfirmTarget {
                            id: row_id,
                            reg_gen,
                            scope: row_scope.clone(),
                            settings_gen,
                            old_checked: checked,
                            next_checked,
                            copy,
                        },
                        opener,
                        window,
                        app,
                    );
                } else {
                    commit_settings_toggle(
                        &row_shell,
                        commit.clone(),
                        invalidates_tabs,
                        next_checked,
                        None,
                        window,
                        app,
                    );
                }
            }),
        );
        rows.push(control_row(
            state.label,
            state.description,
            control,
            stacked,
            palette,
        ));
    }
    rows
}

pub(super) fn render_toggle_confirm_overlay(
    prompt: &Entity<SettingsToggleConfirmPrompt>,
    active_page: bool,
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    mode: ThemeMode,
    window: &mut Window,
    app: &mut App,
) -> Option<AnyElement> {
    let current_gen = shell.read(app).state.settings_open_gen;
    if !active_page
        || prompt
            .read(app)
            .target
            .as_ref()
            .is_some_and(|target| target.settings_gen != current_gen)
    {
        if prompt.read(app).target.is_some() {
            let _ = SettingsToggleConfirmPrompt::clear(prompt, app);
        }
        return None;
    }
    let initial = {
        let state = prompt.read(app);
        state.target.as_ref()?;
        state
            .needs_focus
            .take()
            .then(|| state.buttons.initial(true).clone())
    };
    if let Some(handle) = initial {
        window.focus(&handle, app);
    }
    let state = prompt.read(app);
    let target = state.target.clone()?;
    let lang = shell.read(app).state().display_language.as_str();

    let dismiss: ConfirmAction = {
        let prompt = prompt.clone();
        Rc::new(move |window, app| SettingsToggleConfirmPrompt::close(&prompt, window, app))
    };
    let accept: ConfirmAction = {
        let (prompt, shell, target) = (prompt.clone(), shell.clone(), target.clone());
        Rc::new(move |window, app| {
            let validated = {
                let view = shell.read(app);
                let current_scope = view.settings_scope();
                if view.state.settings_open_gen != target.settings_gen
                    || !current_scope.same_identity(&target.scope)
                {
                    None
                } else {
                    view.contributions
                        .editor_general_toggle(target.id)
                        .filter(|(reg_gen, _)| *reg_gen == target.reg_gen)
                        .map(|(_, row)| {
                            (
                                current_scope,
                                row.read.clone(),
                                row.commit.clone(),
                                row.invalidates_tabs,
                                view.contributions.locale.clone(),
                            )
                        })
                }
            };
            let Some((current_scope, read, commit, invalidates_tabs, locale)) = validated else {
                SettingsToggleConfirmPrompt::close(&prompt, window, app);
                return;
            };
            let still_matches = read(&current_scope, locale, app).is_some_and(|current| {
                current.checked == target.old_checked
                    && current.confirm.as_ref() == Some(&target.copy)
            });
            if !still_matches {
                SettingsToggleConfirmPrompt::close(&prompt, window, app);
                return;
            }
            let opener = SettingsToggleConfirmPrompt::clear(&prompt, app);
            commit_settings_toggle(
                &shell,
                commit,
                invalidates_tabs,
                target.next_checked,
                opener,
                window,
                app,
            );
        })
    };
    let keys = {
        let (prompt, dismiss, accept) = (prompt.clone(), dismiss.clone(), accept.clone());
        move |event: &KeyDownEvent, window: &mut Window, app: &mut App| {
            let buttons = prompt.read(app).buttons.clone();
            match confirm_key(&buttons, true, event, window, app) {
                Some(ConfirmKey::Dismiss) => dismiss(window, app),
                Some(ConfirmKey::Confirm) => accept(window, app),
                None if event.keystroke.key == "tab" => {}
                None => return,
            }
            window.prevent_default();
            app.stop_propagation();
        }
    };

    let viewport = window.viewport_size();
    let ids = ConfirmIds {
        dialog: "settings-editor-toggle-confirm",
        close: "settings-editor-toggle-confirm-close",
        cancel: "settings-editor-toggle-confirm-cancel",
        confirm: "settings-editor-toggle-confirm-confirm",
        close_icon: ui::snap_id!("desktop.settings.editor.toggle_confirm.close.icon"),
        title: ui::snap_id!("desktop.settings.editor.toggle_confirm.title"),
        body: ui::snap_id!("desktop.settings.editor.toggle_confirm.body"),
        description: ui::snap_id!("desktop.settings.editor.toggle_confirm.description"),
    };
    let snaps = ConfirmSnapshots {
        dialog: ui::snap_id!("desktop.settings.editor.toggle_confirm"),
        close: ui::snap_id!("desktop.settings.editor.toggle_confirm.close"),
        cancel: ui::snap_id!("desktop.settings.editor.toggle_confirm.cancel"),
        confirm: ui::snap_id!("desktop.settings.editor.toggle_confirm.confirm"),
    };
    let card = ConfirmModal {
        ids,
        title: target.copy.title,
        description: target.copy.body,
        confirm_label: target.copy.confirm_label,
        language: lang,
        writable: true,
        focus: &state.buttons,
        scroll: &state.scroll,
        entity: shell.entity_id(),
        viewport: (viewport.width.into(), viewport.height.into()),
        theme: mode,
        palette,
        dismiss: dismiss.clone(),
        confirm: accept,
    }
    .render_styled(target.copy.destructive, None, Some(snaps), Some(window));

    let layer = div()
        .id("settings-editor-toggle-confirm-layer")
        .track_focus(&state.focus)
        .capture_key_down(keys);
    Some(float_confirm(
        layer,
        "settings-editor-toggle-confirm-backdrop",
        card,
        (palette, viewport),
        (&dismiss, false),
    ))
}
