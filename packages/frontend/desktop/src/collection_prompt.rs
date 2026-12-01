//! Shared modal prompt for creating and renaming workspace collections.

use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    AnyElement, BoxShadow, Context, Entity, FocusHandle, FontWeight, InteractiveElement,
    KeyDownEvent, ParentElement, StatefulInteractiveElement, Styled, Window, div, prelude::*, px,
    svg,
};
use ui_tokens::Rgba;

use crate::{
    CLOSE_ICON_SVG, DesktopFlexExt as _, DesktopPalette, DesktopRoute,
    confirm_modal::{ConfirmAction, float_confirm},
    sidebar::SidebarSection,
    theme_color, theme_shadow, theme_tokens_for,
    views_extra::TextField,
    workbench::DesktopShellView,
};

const LAYER_ID: &str = "desktop.collection_prompt.layer";
const BACKDROP_ID: &str = "desktop.collection_prompt.backdrop";
const DIALOG_ID: &str = "desktop.collection_prompt";
const CLOSE_ID: &str = "desktop.collection_prompt.close";
const INPUT_ID: &str = "desktop.collection_prompt.input";
const CANCEL_ID: &str = "desktop.collection_prompt.cancel";
const SAVE_ID: &str = "desktop.collection_prompt.save";

/// Modal state for creating a new collection or renaming an existing one.
pub(crate) struct CollectionPrompt {
    workspace_id: String,
    collection_id: Option<String>,
    target_pane: Option<usize>,
    pub(crate) dialog_focus: FocusHandle,
    close_focus: FocusHandle,
    input_focus: FocusHandle,
    cancel_focus: FocusHandle,
    save_focus: FocusHandle,
    input: Entity<TextField>,
}

impl CollectionPrompt {
    fn active_focus(&self, window: &Window) -> FocusHandle {
        [
            &self.input_focus,
            &self.cancel_focus,
            &self.save_focus,
            &self.close_focus,
            &self.dialog_focus,
        ]
        .into_iter()
        .find(|focus| focus.is_focused(window))
        .cloned()
        .unwrap_or_else(|| self.dialog_focus.clone())
    }
}

impl DesktopShellView {
    pub(crate) fn has_collection_overlay(&self) -> bool {
        self.state.collection_editor.is_some() || self.collection_prompt.is_some()
    }

    pub(crate) fn reconcile_collection_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(prompt) = &self.collection_prompt {
            let missing_target = prompt
                .collection_id
                .as_deref()
                .is_some_and(|id| self.state.store.collection_record(id).is_none());
            let conflict = self.cloud.dialog.is_some()
                || self.state.quick_search.open
                || self.state.modal.is_some()
                || self.state.collection_editor.is_some()
                || self.is_workspace_readonly()
                || prompt.workspace_id != self.state.store.active_workspace().id
                || missing_target;
            if conflict {
                self.collection_prompt = None;
            }
        }
        crate::sidebar::reconcile_link_picker(self, window, cx);
        self.has_collection_overlay() || self.state.sidebar.has_blocking_modal()
    }

    pub(crate) fn active_collection_modal_focus(
        &self,
        editor_focus: &FocusHandle,
        window: &Window,
    ) -> Option<FocusHandle> {
        if self.state.collection_editor.is_some() {
            Some(editor_focus.clone())
        } else {
            self.collection_prompt
                .as_ref()
                .map(|prompt| prompt.active_focus(window))
        }
    }

    /// Open the collection prompt modal in create (`collection_id == None`) or rename mode.
    pub(crate) fn open_collection_prompt(
        &mut self,
        collection_id: Option<String>,
        target_pane: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_workspace_readonly() {
            return;
        }
        let initial_name = match &collection_id {
            Some(id) => match self.state.store.collection_record(id) {
                Some(collection) => collection.name.clone(),
                None => return,
            },
            None => String::new(),
        };

        self.state.sidebar.popup = None;
        self.close_header_overlay(window, cx);
        self.drop_stale_page_header_overlay(true, window, cx);
        let shell_entity = cx.entity();
        let notify_shell = shell_entity.clone();
        let placeholder = Key::ShellFilterCollectionNamePlaceholder.t(self.state.locale());
        let input_focus = cx.focus_handle();
        let input = cx.new(|_| {
            TextField::new(
                input_focus.clone(),
                shell_entity,
                (INPUT_ID.into(), DIALOG_ID),
                placeholder,
                initial_name,
                move |_, app| {
                    notify_shell.update(app, |_, cx| cx.notify());
                },
            )
            .plain(14.0)
            .box_metrics(30.0, 8.0)
        });
        if self.modal_return_focus.is_none() {
            self.modal_return_focus = window
                .focused(cx)
                .or_else(|| Some(self.focus_handle.clone()));
        }
        let workspace_id = self.state.store.active_workspace().id.clone();
        self.collection_prompt = Some(CollectionPrompt {
            workspace_id,
            collection_id,
            target_pane,
            dialog_focus: cx.focus_handle(),
            close_focus: cx.focus_handle(),
            input_focus: input_focus.clone(),
            cancel_focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            input,
        });
        window.focus(&input_focus, cx);
        cx.notify();
    }

    /// Dismiss the collection prompt modal without applying changes.
    pub(crate) fn close_collection_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.collection_prompt.take().is_some() {
            self.update_shell_focus(None, window, cx);
            cx.notify();
        }
    }

    /// Commit the collection create or rename if the workspace is writable and name is non-blank.
    pub(crate) fn confirm_collection_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prompt) = &self.collection_prompt else {
            return;
        };
        if prompt.workspace_id != self.state.store.active_workspace().id {
            self.close_collection_prompt(window, cx);
            return;
        }
        if self.is_workspace_readonly() {
            return;
        }
        let name = prompt.input.read(cx).text().trim().to_owned();
        if name.is_empty() {
            return;
        }
        let collection_id = prompt.collection_id.clone();
        let target_pane = prompt.target_pane;
        self.collection_prompt = None;

        let changed = match collection_id {
            Some(id) => {
                let unchanged = self
                    .state
                    .store
                    .collection_record(&id)
                    .is_some_and(|row| row.name == name);
                !unchanged && self.state.store.rename_collection(&id, &name)
            }
            None => {
                if let Some(id) = self.state.store.create_collection_returning_id(&name) {
                    self.state
                        .sidebar
                        .expanded_sections
                        .insert(SidebarSection::Collections);
                    if let Some(pane) = target_pane.filter(|&p| p < self.state.split.panes.len()) {
                        self.state.split.focus_pane(pane);
                    }
                    self.state
                        .navigate_active_pane(DesktopRoute::Collection(id));
                    true
                } else {
                    false
                }
            }
        };

        if changed {
            self.sync_editors(cx);
            self.flush_persistence();
        }
        self.update_shell_focus(None, window, cx);
        cx.notify();
    }

    /// Handle modal-level navigation and submit/dismiss keys while the prompt is open.
    pub(crate) fn capture_collection_prompt_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(prompt) = &self.collection_prompt else {
            return false;
        };
        let (composing, text_blank) = {
            let field = prompt.input.read(cx);
            (field.composing(), field.text().trim().is_empty())
        };
        let dialog_focus = prompt.dialog_focus.clone();
        let close_focus = prompt.close_focus.clone();
        let input_focus = prompt.input_focus.clone();
        let cancel_focus = prompt.cancel_focus.clone();
        let save_focus = prompt.save_focus.clone();
        let can_save = !self.is_workspace_readonly() && !text_blank;

        if !dialog_focus.contains_focused(window, cx) {
            window.focus(&input_focus, cx);
        }

        let modifiers = &event.keystroke.modifiers;
        match event.keystroke.key.as_str() {
            "tab"
                if modifiers.number_of_modifiers() == u8::from(modifiers.shift)
                    && !(input_focus.is_focused(window) && composing) =>
            {
                window.prevent_default();
                cx.stop_propagation();
                let stops = [close_focus, input_focus, cancel_focus, save_focus];
                let len = if can_save { 4 } else { 3 };
                let current = stops[..len].iter().position(|stop| stop.is_focused(window));
                let next = match (current, modifiers.shift) {
                    (Some(index), true) => (index + len - 1) % len,
                    (Some(index), false) => (index + 1) % len,
                    (None, true) => len - 1,
                    (None, false) => 0,
                };
                window.focus(&stops[next], cx);
                true
            }
            "enter" if !modifiers.modified() && !composing => {
                window.prevent_default();
                cx.stop_propagation();
                if !event.is_held {
                    if cancel_focus.is_focused(window) || close_focus.is_focused(window) {
                        self.close_collection_prompt(window, cx);
                    } else {
                        self.confirm_collection_prompt(window, cx);
                    }
                }
                true
            }
            "space"
                if !modifiers.modified()
                    && (close_focus.is_focused(window)
                        || cancel_focus.is_focused(window)
                        || save_focus.is_focused(window)) =>
            {
                window.prevent_default();
                cx.stop_propagation();
                if !event.is_held {
                    if close_focus.is_focused(window) || cancel_focus.is_focused(window) {
                        self.close_collection_prompt(window, cx);
                    } else if can_save {
                        self.confirm_collection_prompt(window, cx);
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// Render the floating collection prompt dialog when open.
    pub(crate) fn render_collection_prompt(
        &self,
        palette: DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let prompt = self.collection_prompt.as_ref()?;
        let locale = self.state.locale();
        let theme = self.state.theme;
        let creating = prompt.collection_id.is_none();
        let writable = !self.is_workspace_readonly();
        let can_save = writable && !prompt.input.read(cx).text().trim().is_empty();
        let title = if creating {
            Key::ShellFilterSaveAsNewCollection.t(locale)
        } else {
            Key::ShellWorkbenchRename.t(locale)
        };
        let cancel_label = Key::ShellWorkbenchCancel.t(locale);
        let save_label = Key::ShellWorkbenchSave.t(locale);

        let tokens = theme_tokens_for(theme);
        let token = |name, fallback| theme_color(tokens, name, fallback);
        let panel_bg = token(
            "--affine-background-overlay-panel-color",
            tokens.background_overlay_panel,
        );
        let border = token(
            "--affine-v2-layer-insideBorder-blackBorder",
            Rgba::new(0, 0, 0, 26),
        );
        let secondary = panel_bg.blend(token(
            "--affine-v2-button-secondary",
            Rgba::new(255, 255, 255, 255),
        ));
        let input_bg = panel_bg.blend(token(
            "--affine-v2-input-background",
            Rgba::new(255, 255, 255, 255),
        ));
        let confirm_fill = panel_bg.blend(token(
            "--affine-v2-button-primary",
            Rgba::new(30, 150, 235, 255),
        ));
        let primary_border = token(
            "--affine-v2-layer-insideBorder-primaryBorder",
            Rgba::new(30, 150, 235, 255),
        );
        let ring = move |style: ui::StyleRefinement| {
            style.shadow(
                [BoxShadow::new(px(0.0), px(0.0), primary_border).spread_radius(px(1.0))]
                    .into_iter()
                    .collect(),
            )
        };
        let input_border = if prompt.input_focus.is_focused(window) {
            primary_border
        } else {
            border
        };

        let entity = cx.entity();
        let dismiss: ConfirmAction = {
            let entity = entity.clone();
            Rc::new(move |window, app| {
                entity.update(app, |shell, cx| shell.close_collection_prompt(window, cx));
            })
        };
        let cancel_dismiss = Rc::clone(&dismiss);
        let save_entity = entity.clone();
        let viewport = window.viewport_size();
        let card_width = (f32::from(viewport.width) - 20.0).clamp(0.0, 461.0);

        let close_button = div()
            .id(CLOSE_ID)
            .snapshot(
                ui::snap_id!("{CLOSE_ID}"),
                Some(ui::snap_id!("{DIALOG_ID}")),
            )
            .track_focus(&prompt.close_focus)
            .tab_index(0)
            .absolute()
            .top(px(22.0))
            .right(px(20.0))
            .w(px(24.0))
            .h(px(24.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .bg(panel_bg)
            .hover(move |style| style.bg(panel_bg.blend(palette.hover_overlay)))
            .focus(ring)
            .on_click(move |_, window, app| {
                app.stop_propagation();
                dismiss(window, app);
            })
            .child(
                svg()
                    .data(CLOSE_ICON_SVG)
                    .size(px(16.0))
                    .text_color(palette.text_secondary),
            );

        let cancel_button = prompt_button(CANCEL_ID, cancel_label, palette, secondary, border)
            .snapshot(
                ui::snap_id!("{CANCEL_ID}"),
                Some(ui::snap_id!("{DIALOG_ID}")),
            )
            .track_focus(&prompt.cancel_focus)
            .tab_index(0)
            .cursor_pointer()
            .hover(move |style| style.bg(secondary.blend(palette.hover_overlay)))
            .focus(ring)
            .on_click(move |_, window, app| {
                app.stop_propagation();
                cancel_dismiss(window, app);
            });

        let save_border = if can_save { primary_border } else { border };
        let save_button = prompt_button(SAVE_ID, save_label, palette, confirm_fill, save_border)
            .snapshot(ui::snap_id!("{SAVE_ID}"), Some(ui::snap_id!("{DIALOG_ID}")))
            .text_color(ui::white())
            .track_focus(&prompt.save_focus);
        let save_button = if can_save {
            save_button
                .tab_index(0)
                .cursor_pointer()
                .hover(move |style| style.bg(confirm_fill.blend(palette.hover_overlay)))
                .focus(ring)
                .on_click(move |_, window, app| {
                    app.stop_propagation();
                    save_entity.update(app, |shell, cx| {
                        shell.confirm_collection_prompt(window, cx);
                    });
                })
        } else {
            save_button.opacity(0.5)
        };

        let mut footer = div()
            .flex()
            .flex_wrap()
            .flex_shrink(0.0)
            .pt(px(24.0))
            .gap(px(20.0))
            .child(cancel_button)
            .child(save_button);
        footer.style().justify_content = Some(ui::JustifyContent::FlexEnd);

        let card = div()
            .id(DIALOG_ID)
            .snapshot(
                ui::snap_id!("{DIALOG_ID}"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .snapshot_text(title)
            .track_focus(&prompt.dialog_focus)
            .occlude()
            .relative()
            .flex()
            .flex_col()
            .w(px(card_width))
            .min_w(px(0.0))
            .min_h(px(194.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(border)
            .bg(panel_bg)
            .text_color(palette.text_primary)
            .shadow(theme_shadow(theme, "--affine-popover-shadow"))
            .child(close_button)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .px(px(24.0))
                    .py(px(20.0))
                    .child(
                        div()
                            .pr(px(32.0))
                            .mb(px(12.0))
                            .text_size(px(18.0))
                            .line_height(px(26.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .py(px(8.0))
                            .text_size(px(14.0))
                            .line_height(px(22.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_secondary)
                            .child(Key::ShellWorkbenchNameLabel.t(locale)),
                    )
                    .child(
                        div()
                            .h(px(32.0))
                            .px(px(2.0))
                            .flex()
                            .items_center()
                            .rounded(px(8.0))
                            .bg(input_bg)
                            .border_1()
                            .border_color(input_border)
                            .child(div().flex_1().min_w_0().child(prompt.input.clone())),
                    )
                    .when(creating, |body| {
                        body.child(
                            div()
                                .pt(px(12.0))
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(palette.text_secondary)
                                .child(Key::ShellFilterCollectionCreateTips.t(locale)),
                        )
                    })
                    .child(footer),
            );

        let backdrop_dismiss: ConfirmAction = {
            let entity = entity;
            Rc::new(move |window, app| {
                entity.update(app, |shell, cx| shell.close_collection_prompt(window, cx));
            })
        };
        Some(float_confirm(
            div().id(LAYER_ID),
            BACKDROP_ID,
            card,
            (palette, viewport),
            (&backdrop_dismiss, false),
        ))
    }
}

fn prompt_button(
    id: &'static str,
    label: &'static str,
    palette: DesktopPalette,
    fill: ui::Hsla,
    border: ui::Hsla,
) -> ui::Stateful<ui::Div> {
    div()
        .id(id)
        .snapshot_text(label)
        .h(px(32.0))
        .px(px(18.0))
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .justify_center()
        .rounded(px(8.0))
        .border_1()
        .border_color(border)
        .bg(fill)
        .text_size(px(14.0))
        .line_height(px(22.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_primary)
        .child(label)
}
