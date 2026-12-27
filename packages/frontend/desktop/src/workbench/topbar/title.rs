use ui::{
    AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Render, Styled, Subscription, Window, div, px,
};

use super::{DesktopPalette, DesktopShellView, DocTarget};
use crate::widgets::{
    ClickPreedit, LinePaint, input_canvas, single_line_ime,
    single_line_input::{
        EditKeyOutcome, LineStyle, SingleLineCore, SingleLineHost, consume_key, notify_ime,
    },
};

pub(in crate::workbench) struct TitleEdit {
    pub(super) target: DocTarget,
    pub(super) input: Entity<TitleInput>,
    original: String,
    in_dialog: bool,
    _blur: Subscription,
}

impl TitleEdit {
    pub(super) fn is_dialog(&self) -> bool {
        self.in_dialog
    }
}

#[cfg(test)]
impl TitleEdit {
    pub(in crate::workbench) fn text(&self, app: &ui::App) -> String {
        self.input.read(app).text()
    }
}

impl DesktopShellView {
    pub(super) fn begin_title_edit(
        &mut self,
        target: DocTarget,
        original: String,
        palette: DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.store.is_readonly_sqlite() || !target.activate(self) {
            return;
        }
        self.finish_title_edit(true, cx);
        self.close_header_overlay(window, cx);
        self.mount_title_edit(target, original, false, palette, window, cx);
    }

    pub(super) fn begin_dialog_title_edit(
        &mut self,
        target: DocTarget,
        original: String,
        palette: DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_edit_doc(&target.doc) {
            return;
        }
        self.finish_title_edit(true, cx);
        self.mount_title_edit(target, original, true, palette, window, cx);
    }

    fn mount_title_edit(
        &mut self,
        target: DocTarget,
        original: String,
        in_dialog: bool,
        palette: DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        let mut core = SingleLineCore::new(original.clone());
        core.buffer.select_all();
        let shell = cx.weak_entity();
        let input = cx.new(|_| TitleInput {
            core,
            focus: focus.clone(),
            in_dialog,
            focus_on_mount: in_dialog,
            palette,
            shell,
        });
        let blur = cx.on_focus_out(&focus, window, |shell, _, _, cx| {
            shell.finish_title_edit(true, cx);
        });
        self.title_edit = Some(TitleEdit {
            target,
            input,
            original,
            in_dialog,
            _blur: blur,
        });
        if !in_dialog {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    pub(in crate::workbench) fn title_is_composing(&self, cx: &Context<Self>) -> bool {
        self.title_edit
            .as_ref()
            .is_some_and(|edit| edit.input.read(cx).core.buffer.composing())
    }

    pub(crate) fn finish_title_edit(&mut self, commit: bool, cx: &mut Context<Self>) {
        self.finish_title_edit_inner(commit, None, cx);
    }

    fn commit_title_edit_with_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.finish_title_edit_inner(true, Some(text), cx);
    }

    fn finish_title_edit_inner(
        &mut self,
        commit: bool,
        committed_text: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.title_edit.take() else {
            return;
        };
        if commit
            && !self.state.store.is_readonly_sqlite()
            && edit.target.workspace == self.state.store.active_workspace().id
        {
            let text = committed_text.unwrap_or_else(|| {
                edit.input
                    .read(cx)
                    .core
                    .buffer
                    .clone()
                    .into_committed_text()
            });
            if text != edit.original {
                self.sync_editors(cx);
                self.state.rename_header_doc(&edit.target.doc, &text);
                self.flush_persistence();
            }
        }
        cx.notify();
    }
}

pub(super) struct TitleInput {
    core: SingleLineCore,
    focus: FocusHandle,
    in_dialog: bool,
    focus_on_mount: bool,
    palette: DesktopPalette,
    shell: ui::WeakEntity<DesktopShellView>,
}

impl TitleInput {
    fn handle_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let is_mac = cx.platform_info().is_mac();
        if !self.in_dialog && !self.core.composing() && (mods.platform || mods.control) {
            let core = &self.core;
            if self
                .shell
                .update(cx, |shell, cx| {
                    let Some(action) = (!cfg!(target_arch = "wasm32") && !shell.state.web_chrome)
                        .then(|| {
                            DesktopShellView::app_tab_shortcut_action(
                                event,
                                is_mac,
                                shell.state.peek_view.is_open(),
                            )
                        })
                        .flatten()
                    else {
                        return false;
                    };
                    if action != 0 && shell.tab_input_needs_protection(cx) {
                        return true;
                    }
                    if !shell.can_apply_app_tab_shortcut(action) {
                        return false;
                    }
                    shell.commit_title_edit_with_text(core.buffer.display_text(), cx);
                    shell.handle_app_tab_shortcut(event, window, cx)
                })
                .unwrap_or(false)
            {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if !self.core.composing() && key == "v" && (mods.control || mods.platform) {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let single_line = text.replace(['\r', '\n'], " ");
                self.core.buffer.replace(None, &single_line);
                self.changed(window, cx);
                consume_key(window, cx);
            }
            return;
        }
        match self.core.handle_edit_key(&event.keystroke, window, cx) {
            EditKeyOutcome::Handled | EditKeyOutcome::Edited => self.changed(window, cx),
            EditKeyOutcome::Unhandled if self.in_dialog && matches!(key, "enter" | "escape") => {
                let _ = self.shell.update(cx, |shell, cx| {
                    if key == "enter" {
                        shell.commit_title_edit_with_text(self.core.buffer.display_text(), cx);
                    } else {
                        shell.finish_title_edit(false, cx);
                    }
                    window.focus(&shell.header_focus, cx);
                });
                consume_key(window, cx);
            }
            EditKeyOutcome::Unhandled if !matches!(key, "enter" | "escape" | "tab") => {
                cx.stop_propagation()
            }
            _ => {}
        }
    }

    #[cfg(test)]
    pub(super) fn text(&self) -> String {
        self.core.buffer.display_text()
    }

    fn changed(&self, window: &Window, cx: &mut Context<Self>) {
        notify_ime(&self.focus, window);
        cx.notify();
    }
}

impl Render for TitleInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_on_mount {
            self.focus_on_mount = false;
            let focus = self.focus.clone();
            window.defer(cx, move |window, cx| {
                window.focus(&focus, cx);
            });
        }
        let palette = self.palette;
        let style = self.line_style();
        let (elem_id, snap_id, snap_parent, height) = if self.in_dialog {
            (
                "doc-info-title-input",
                ui::snap_id!("desktop.header.info.title.input"),
                Some(ui::snap_id!("desktop.header.dialog")),
                px(32.0),
            )
        } else {
            (
                "topbar-title-input",
                ui::snap_id!("desktop.topbar.title_input"),
                Some(ui::snap_id!("desktop.workbench.topbar")),
                px(30.0),
            )
        };
        div()
            .id(elem_id)
            .snapshot(snap_id, snap_parent)
            .snapshot_focused(self.focus.is_focused(window))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::handle_key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                    let style = this.line_style();
                    if this
                        .core
                        .click(event, &this.focus, style, ClickPreedit::Commit, window, cx)
                    {
                        this.changed(window, cx);
                    }
                    cx.stop_propagation();
                }),
            )
            .cursor(ui::CursorStyle::IBeam)
            .w_full()
            .h(height)
            .relative()
            .rounded(px(4.0))
            .border_1()
            .border_color(palette.accent)
            .overflow_hidden()
            .child(
                input_canvas(
                    cx.entity(),
                    self.focus.clone(),
                    style,
                    LinePaint {
                        caret_inset: px(4.0),
                        ..palette.into()
                    },
                    true,
                    true,
                )
                .absolute()
                .top_0()
                .bottom(px(0.0))
                .left(px(5.0))
                .right(px(5.0)),
            )
    }
}

impl SingleLineHost for TitleInput {
    fn input(&self) -> &SingleLineCore {
        &self.core
    }
    fn input_mut(&mut self) -> &mut SingleLineCore {
        &mut self.core
    }
    fn line_style(&self) -> LineStyle {
        LineStyle {
            text: self.palette.text_primary,
            ..LineStyle::new(px(if self.in_dialog { 18.0 } else { 16.0 }))
        }
    }
    fn ime_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut SingleLineCore),
    ) {
        edit(&mut self.core);
        self.changed(window, cx);
    }
}
single_line_ime!(TitleInput);
