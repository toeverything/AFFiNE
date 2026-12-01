//! Workspace preference, template, backup export, and deletion pages for `SettingsModal`.

use std::rc::Rc;

use ui::{
    App, Div, Entity, FocusHandle, FontWeight, InteractiveElement, KeyDownEvent, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use super::{
    MODAL_ID, SettingsModal, WorkspaceSummary,
    controls::{FocusStops, control_row, description_text, focus_stop, section, value_row},
    i18n::strings_for,
    template_picker::{TemplateTarget, menu_state, template_selector, toggle_switch},
    text_input::keyed_input,
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, OverlayScroll,
        confirm_key, float_confirm,
    },
    workbench::DesktopShellView,
};

const WORKSPACE_NAME_INPUT_ID: &str = "desktop.settings.preference.workspace_name";
const SAVE_NAME_ID: &str = "desktop.settings.preference.save_name";
const JOURNAL_TEMPLATE_ID: &str = "desktop.settings.preference.journal_template";
const PAGE_TEMPLATE_TOGGLE_ID: &str = "desktop.settings.preference.page_template_toggle";
const PAGE_TEMPLATE_ID: &str = "desktop.settings.preference.page_template";
const CURRENT_DOC_TEMPLATE_ID: &str = "desktop.settings.preference.current_doc_template";
const DELETE_WORKSPACE_ID: &str = "desktop.settings.preference.delete_workspace";

pub(super) struct DeleteWorkspacePrompt {
    pub(super) open: bool,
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
        opener: FocusHandle,
        window: &mut Window,
        app: &mut App,
    ) {
        let initial = prompt.update(app, |state, cx| {
            state.open = true;
            state.opener = Some(opener);
            state.scroll = OverlayScroll::default();
            cx.notify();
            state.buttons.initial(writable).clone()
        });
        window.focus(&initial, app);
    }

    pub(super) fn close(prompt: &Entity<Self>, window: &mut Window, app: &mut App) {
        let opener = prompt.update(app, |state, cx| {
            state.open = false;
            cx.notify();
            state.opener.take()
        });
        if let Some(handle) = opener {
            window.focus(&handle, app);
        }
    }
}

impl SettingsModal {
    pub(super) fn workspace_preference_sections(
        &self,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let shell_read = self.shell.read(app);
        let state = shell_read.state();
        let workspace = WorkspaceSummary::of(shell_read);
        let readonly = state.store.is_readonly_sqlite();
        let mode = state.theme;
        let palette = self.palette;
        let t = strings_for(&state.display_language);
        let template_settings = state.store.template_settings();
        let active_doc = state
            .split
            .active()
            .active_route()
            .doc_id()
            .and_then(|id| state.store.get_doc(id))
            .filter(|entry| !entry.meta.trashed)
            .map(|entry| {
                let title = if entry.meta.title.trim().is_empty() {
                    t.untitled.to_owned()
                } else {
                    entry.meta.title.clone()
                };
                (
                    entry.meta.id.clone(),
                    title,
                    state.store.doc_is_template(&entry.meta.id),
                )
            });

        let name_shell_submit = self.shell.downgrade();
        let name_shell_change = self.shell.downgrade();
        let name_input = keyed_input(
            SharedString::new_static(WORKSPACE_NAME_INPUT_ID),
            ui::snap_id!("{WORKSPACE_NAME_INPUT_ID}"),
            &workspace.name,
            t.workspace_name_placeholder,
            readonly,
            palette,
            Some(Rc::new(move |_, _, app| {
                let _ = name_shell_change.update(app, |_, cx| cx.notify());
            })),
            Some(Rc::new(move |value, _, app| {
                let _ = name_shell_submit.update(app, |view, cx| {
                    view.rename_active_workspace(&value, cx);
                });
            })),
            None,
            stops,
            window,
            app,
        );
        let input_text = name_input.read(app).text().to_owned();
        let trimmed = input_text.trim().to_owned();
        let dirty = !readonly && !trimmed.is_empty() && trimmed != workspace.name;
        let initial: String = workspace
            .name
            .trim()
            .chars()
            .next()
            .map_or_else(|| "?".into(), |ch| ch.to_uppercase().collect());

        let mut profile_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(16.0))
            .child(
                div()
                    .size(px(56.0))
                    .flex_shrink(0.0)
                    .rounded(px(8.0))
                    .bg(palette.accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(22.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::white())
                    .child(initial),
            )
            .child(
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
                            .child(t.workspace_name),
                    )
                    .child({
                        let mut input_line = div().flex().items_center().gap(px(10.0)).flex_wrap();
                        let mut input_wrap = div().w(px(240.0)).min_w_0();
                        input_wrap.style().max_size.width = Some(ui::relative(1.0).into());
                        input_line = input_line.child(input_wrap.child(name_input.clone()));
                        if dirty {
                            let stop = focus_stop(SAVE_NAME_ID, stops, window, app);
                            let focused = stop.handle.is_focused(window);
                            let keyboard = window.last_input_was_keyboard();
                            let click_focus = stop.handle.clone();
                            let save_shell = self.shell.downgrade();
                            let save_input = name_input.clone();
                            let key_shell = self.shell.downgrade();
                            let key_input = name_input.clone();
                            let key_stop = stop.clone();
                            input_line = input_line.child(
                                div()
                                    .id(SAVE_NAME_ID)
                                    .snapshot(SAVE_NAME_ID, Some(MODAL_ID))
                                    .snapshot_focused(focused)
                                    .track_focus(&stop.handle)
                                    .relative()
                                    .h(px(32.0))
                                    .px(px(12.0))
                                    .rounded(px(8.0))
                                    .bg(palette.accent)
                                    .hover(move |s| s.bg(palette.accent.opacity(0.88)))
                                    .border_1()
                                    .border_color(if focused && keyboard {
                                        palette.text_primary
                                    } else {
                                        ui::transparent_black()
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ui::white())
                                    .on_mouse_down(MouseButton::Left, move |_, window, app| {
                                        window.focus(&click_focus, app);
                                    })
                                    .on_click(move |_, _, app| {
                                        let value = save_input.read(app).text().to_owned();
                                        let renamed = save_shell
                                            .update(app, |view, cx| {
                                                view.rename_active_workspace(&value, cx)
                                            })
                                            .unwrap_or(false);
                                        if renamed {
                                            save_input.update(app, |field, cx| {
                                                field.commit_source(value.trim(), cx);
                                            });
                                        }
                                    })
                                    .on_key_down(move |event, window, app| {
                                        if matches!(event.keystroke.key.as_str(), "enter" | "space")
                                            && !event.keystroke.modifiers.modified()
                                        {
                                            key_stop.reveal(window);
                                            let value = key_input.read(app).text().to_owned();
                                            let renamed = key_shell
                                                .update(app, |view, cx| {
                                                    view.rename_active_workspace(&value, cx)
                                                })
                                                .unwrap_or(false);
                                            if renamed {
                                                key_input.update(app, |field, cx| {
                                                    field.commit_source(value.trim(), cx);
                                                });
                                            }
                                            window.prevent_default();
                                            app.stop_propagation();
                                        }
                                    })
                                    .child(stop.probe())
                                    .child(t.save),
                            );
                        }
                        input_line
                    }),
            );
        profile_row.style().max_size.width = Some(ui::relative(1.0).into());

        let info_section = section(
            Some(t.info_section),
            [
                profile_row,
                value_row(t.sync_status, workspace.sync, palette),
            ],
            palette,
        );

        let tpl_menu = menu_state(window, app);
        let journal_picker = template_selector(
            JOURNAL_TEMPLATE_ID,
            TemplateTarget::Journal,
            template_settings.journal_template_id.as_deref(),
            readonly,
            t,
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
            readonly,
            palette,
            stops,
            window,
            app,
            {
                let shell = self.shell.downgrade();
                Rc::new(move |next, app| {
                    let _ = shell.update(app, |view, cx| {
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
                t.journal_template,
                t.journal_template_desc,
                journal_picker,
                stacked,
                palette,
            ),
            control_row(
                t.page_template,
                t.page_template_desc,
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
                readonly,
                t,
                &tpl_menu,
                &self.shell,
                palette,
                mode,
                stops,
                window,
                app,
            );
            template_rows.push(control_row(
                t.select_page_template,
                t.select_page_template_desc,
                page_picker,
                stacked,
                palette,
            ));
        }
        if let Some((doc_id, doc_title, is_tpl)) = active_doc {
            let doc_toggle = toggle_switch(
                CURRENT_DOC_TEMPLATE_ID,
                is_tpl,
                readonly,
                palette,
                stops,
                window,
                app,
                {
                    let shell = self.shell.downgrade();
                    Rc::new(move |next, app| {
                        let _ = shell.update(app, |view, cx| {
                            if view.state.store.set_doc_is_template(&doc_id, next) {
                                view.flush_persistence();
                                cx.notify();
                            }
                        });
                    })
                },
            );
            template_rows.push(control_row(
                t.current_doc_as_template,
                t.current_doc_as_template_desc,
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child({
                        let mut doc_label = div()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .child(doc_title);
                        doc_label.style().max_size.width = Some(px(150.0).into());
                        doc_label
                    })
                    .child(doc_toggle),
                stacked,
                palette,
            ));
        }
        let template_section = section(Some(t.template_section), template_rows, palette);

        let error_fg = palette.danger;
        let delete_row = if readonly {
            div()
                .id(DELETE_WORKSPACE_ID)
                .snapshot(DELETE_WORKSPACE_ID, Some(MODAL_ID))
                .opacity(0.45)
                .cursor(ui::CursorStyle::Arrow)
        } else {
            let prompt = DeleteWorkspacePrompt::keyed(window, app);
            let stop = focus_stop(DELETE_WORKSPACE_ID, stops, window, app);
            let focused = stop.handle.is_focused(window);
            let keyboard = window.last_input_was_keyboard();
            let click_focus = stop.handle.clone();
            let click_prompt = prompt.clone();
            let click_opener = stop.handle.clone();
            let key_prompt = prompt.clone();
            let key_stop = stop.clone();
            div()
                .id(DELETE_WORKSPACE_ID)
                .snapshot(DELETE_WORKSPACE_ID, Some(MODAL_ID))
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
        .p(px(10.0))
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
                        .text_color(error_fg)
                        .child(t.delete_workspace),
                )
                .child(description_text(t.delete_workspace_desc, palette)),
        )
        .child(
            svg()
                .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                .size(px(16.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary),
        );

        vec![
            info_section,
            template_section,
            section(None, [div().child(delete_row)], palette),
        ]
    }
}

pub(super) fn render_delete_confirm_overlay(
    prompt: &Entity<DeleteWorkspacePrompt>,
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    mode: ThemeMode,
    window: &Window,
    app: &App,
) -> Option<ui::AnyElement> {
    let state = prompt.read(app);
    if !state.open {
        return None;
    }
    let shell_read = shell.read(app);
    let t = strings_for(&shell_read.state().display_language);
    let ws_name = shell_read.state.store.active_workspace().name.clone();
    let writable = !shell_read.state.store.is_readonly_sqlite();
    let dismiss: ConfirmAction = {
        let prompt = prompt.clone();
        Rc::new(move |window, app| {
            DeleteWorkspacePrompt::close(&prompt, window, app);
        })
    };
    let accept: ConfirmAction = {
        let (prompt, shell) = (prompt.clone(), shell.clone());
        Rc::new(move |window, app| {
            let deleted = shell.update(app, |view, cx| view.delete_active_workspace(cx));
            DeleteWorkspacePrompt::close(&prompt, window, app);
            if deleted {
                let _ = shell.update(app, |view, cx| view.dismiss_modal(window, cx));
            }
        })
    };
    let keys = {
        let (prompt, shell) = (prompt.clone(), shell.clone());
        move |event: &KeyDownEvent, window: &mut Window, app: &mut App| {
            let writable = !shell.read(app).state.store.is_readonly_sqlite();
            let buttons = prompt.read(app).buttons.clone();
            match confirm_key(&buttons, writable, event, window, app) {
                Some(ConfirmKey::Dismiss) => {
                    DeleteWorkspacePrompt::close(&prompt, window, app);
                    window.prevent_default();
                    app.stop_propagation();
                }
                Some(ConfirmKey::Confirm) => {
                    let deleted = shell.update(app, |view, cx| view.delete_active_workspace(cx));
                    DeleteWorkspacePrompt::close(&prompt, window, app);
                    if deleted {
                        let _ = shell.update(app, |view, cx| view.dismiss_modal(window, cx));
                    }
                    window.prevent_default();
                    app.stop_propagation();
                }
                None if event.keystroke.key == "tab" => {
                    window.prevent_default();
                    app.stop_propagation();
                }
                None => {}
            }
        }
    };
    let viewport = window.viewport_size();
    let card = ConfirmModal {
        ids: ConfirmIds {
            dialog: "desktop.settings.delete_workspace_confirm",
            close: "desktop.settings.delete_workspace_confirm.close",
            cancel: "desktop.settings.delete_workspace_confirm.cancel",
            confirm: "desktop.settings.delete_workspace_confirm.confirm",
            close_icon: ui::snap_id!("desktop.settings.delete_workspace_confirm.close.icon"),
            title: ui::snap_id!("desktop.settings.delete_workspace_confirm.title"),
            body: ui::snap_id!("desktop.settings.delete_workspace_confirm.body"),
            description: ui::snap_id!("desktop.settings.delete_workspace_confirm.description"),
        },
        title: t.delete_workspace_title.into(),
        description: t.delete_workspace_confirm_desc(&ws_name).into(),
        confirm_label: t.delete,
        language: &shell_read.state().display_language,
        writable,
        focus: &state.buttons,
        scroll: &state.scroll,
        entity: shell.entity_id(),
        viewport: (viewport.width.into(), viewport.height.into()),
        theme: mode,
        palette,
        dismiss: dismiss.clone(),
        confirm: accept,
    }
    .render(Some(window));
    let layer = div()
        .id("desktop.settings.delete_workspace_confirm.layer")
        .track_focus(&state.focus)
        .capture_key_down(keys);
    Some(float_confirm(
        layer,
        "desktop.settings.delete_workspace_confirm.backdrop",
        card,
        (palette, viewport),
        &dismiss,
    ))
}
