use std::ops::Range;

use blocksuite_editor::inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte};
use ui::{
    AppContext, Bounds, ClipboardItem, Context, ElementInputHandler, Entity, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, Point,
    Render, ShapedLine, Styled, Subscription, TextAlign, TextRun, UTF16Selection, Window, canvas,
    div, fill, point, px, size,
};

use super::{DesktopPalette, DesktopShellView, DocTarget};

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
        let mut buffer = Utf16ImeBuffer::new(original.clone(), false);
        buffer.select_all();
        let shell = cx.weak_entity();
        let input = cx.new(|_| TitleInput {
            buffer,
            bounds: None,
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
            .is_some_and(|edit| edit.input.read(cx).buffer.composing())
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
            let text = committed_text
                .unwrap_or_else(|| edit.input.read(cx).buffer.clone().into_committed_text());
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
    buffer: Utf16ImeBuffer,
    bounds: Option<Bounds<Pixels>>,
    focus: FocusHandle,
    in_dialog: bool,
    focus_on_mount: bool,
    palette: DesktopPalette,
    shell: ui::WeakEntity<DesktopShellView>,
}

impl TitleInput {
    fn line(&self, bounds: Bounds<Pixels>, window: &Window) -> (ShapedLine, Point<Pixels>) {
        let text = self.buffer.display_text();
        let (selection, reversed) = self.buffer.shown_selection();
        let caret = if reversed {
            selection.start
        } else {
            selection.end
        };
        let byte = utf16_to_byte(&text, caret);
        let mut font = ui::font(ui_tokens::FONT_SANS);
        font.fallbacks = Some(blocksuite_editor::default_font_fallbacks());
        let run = TextRun {
            len: text.len(),
            font,
            color: self.palette.text_primary,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(
            text.into(),
            px(if self.in_dialog { 18.0 } else { 16.0 }),
            &[run],
            None,
        );
        let overflow = (line.x_for_index(byte) + px(1.0) - bounds.size.width).max(px(0.0));
        let origin = point(bounds.origin.x - overflow, bounds.origin.y);
        (line, origin)
    }

    fn index_at(&self, cursor: Point<Pixels>, window: &Window) -> Option<usize> {
        let (line, origin) = self.line(self.bounds?, window);
        let byte = line.closest_index_for_x(cursor.x - origin.x);
        Some(utf16_len(&line.text[..byte]))
    }

    fn handle_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let is_mac = cx.platform_info().is_mac();
        if !self.in_dialog && !self.buffer.composing() && (mods.platform || mods.control) {
            let text = self.buffer.clone().into_committed_text();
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
                    if !shell.can_apply_app_tab_shortcut(action) {
                        return false;
                    }
                    shell.commit_title_edit_with_text(text, cx);
                    shell.handle_app_tab_shortcut(event, window, cx)
                })
                .unwrap_or(false)
            {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if self.buffer.composing() {
            if key == "escape" {
                self.buffer.cancel_preedit();
            } else {
                cx.stop_propagation();
                return;
            }
        } else if self.in_dialog && matches!(key, "enter" | "escape") {
            let commit = key == "enter";
            let text = self.buffer.clone().into_committed_text();
            let _ = self.shell.update(cx, |shell, cx| {
                if commit {
                    shell.commit_title_edit_with_text(text, cx);
                } else {
                    shell.finish_title_edit(false, cx);
                }
                window.focus(&shell.header_focus, cx);
            });
            window.prevent_default();
            cx.stop_propagation();
            return;
        } else if (mods.control || mods.platform) && matches!(key, "a" | "c" | "x" | "v") {
            if key == "a" {
                self.buffer.select_all();
            } else if key == "v" {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    let single_line = text.replace(['\r', '\n'], " ");
                    self.buffer.replace(None, &single_line);
                }
            } else if !self.buffer.selected_text().is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    self.buffer.selected_text().to_owned(),
                ));
                if key == "x" {
                    self.buffer.replace(None, "");
                }
            }
        } else if self
            .buffer
            .key_with_word(
                key,
                mods.shift,
                mods.platform || mods.control,
                mods.alt || (mods.control && !mods.platform),
            )
            .is_none()
        {
            cx.stop_propagation();
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
        self.changed(window, cx);
    }

    #[cfg(test)]
    pub(super) fn text(&self) -> String {
        self.buffer.display_text()
    }

    fn changed(&self, window: &Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        window.notify_text_selection_changed(&self.focus);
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
        let entity = cx.entity();
        let focus = self.focus.clone();
        let palette = self.palette;
        let (selection, reversed) = self.buffer.shown_selection();
        let bounds_entity = entity.clone();
        let (elem_id, snap_id, snap_parent, height) = if self.in_dialog {
            (
                "doc-info-title-input",
                ui::snap_id!("desktop.header.info.title.input"),
                Some("desktop.header.dialog"),
                px(32.0),
            )
        } else {
            (
                "topbar-title-input",
                ui::snap_id!("desktop.topbar.title_input"),
                Some("desktop.workbench.topbar"),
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
                    if let Some(index) = this.index_at(event.position, window) {
                        this.buffer.unmark();
                        this.buffer.move_caret(index, event.modifiers.shift);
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
                canvas(
                    move |bounds, window, cx| bounds_entity.read(cx).line(bounds, window),
                    move |bounds, (line, origin), window, cx| {
                        entity.update(cx, |input, _| input.bounds = Some(bounds));
                        window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                        let from = utf16_to_byte(&line.text, selection.start);
                        let to = utf16_to_byte(&line.text, selection.end);
                        if selection.is_empty() {
                            let x = line.x_for_index(if reversed { from } else { to });
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(origin.x + x, bounds.origin.y + px(4.0)),
                                    size(px(1.0), bounds.size.height - px(8.0)),
                                ),
                                palette.accent,
                            ));
                        } else {
                            for rect in line.selection_rects_for_range(from..to) {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(origin.x + rect.origin.x, bounds.origin.y),
                                        size(rect.size.width, bounds.size.height),
                                    ),
                                    palette.accent_soft,
                                ));
                            }
                        }
                        let _ = line.paint(
                            origin,
                            bounds.size.height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    },
                )
                .absolute()
                .top_0()
                .bottom(px(0.0))
                .left(px(5.0))
                .right(px(5.0)),
            )
    }
}

impl ui::EntityInputHandler for TitleInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (text, range) = self.buffer.text_for_range(range);
        *adjusted = Some(range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (range, reversed) = self.buffer.shown_selection();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer.marked_range()
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.unmark();
        self.changed(window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.replace(range, text);
        self.changed(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.mark(range, text, selection);
        self.changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (line, origin) = self.line(bounds, window);
        let x = |index| origin.x + line.x_for_index(utf16_to_byte(&line.text, index));
        let left = x(range.start).clamp(bounds.left(), bounds.right());
        let right = x(range.end).clamp(left, bounds.right());
        Some(Bounds::new(
            point(left, bounds.top()),
            size((right - left).max(px(1.0)), bounds.size.height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        cursor: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.index_at(cursor, window)
    }
}
