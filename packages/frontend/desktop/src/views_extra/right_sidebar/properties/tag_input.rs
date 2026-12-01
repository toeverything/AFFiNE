//! Single-line field that filters workspace tags and names a new tag.

use std::ops::Range;

use affine_i18n::Key;
use blocksuite_editor::{
    inline_input::Utf16ImeBuffer,
    scroll::{ScrollAxis, wheel_delta},
};
use ui::{
    App, AppContext as _, Bounds, ClipboardItem, Context, Div, ElementInputHandler, Entity,
    EntityInputHandler, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement,
    Pixels, Point, Render, ScrollEvent, Stateful, StatefulInteractiveElement, Styled,
    UTF16Selection, WeakEntity, Window, canvas, div, px,
};

use super::{
    CELL_PADDING, Properties, PropertiesLocation, PropertiesScrollState, PropertyFocusStop,
    ROW_HEIGHT, TagEdit, Tags, apply_tag_edit, input_line::InputLine,
};
use crate::{
    DesktopFlexExt, DesktopPalette, doc_store::DesktopDocStore, workbench::DesktopShellView,
};

pub(super) const TAG_ROW_HEIGHT: f32 = 28.0;
pub(super) const TAG_ROW_GAP: f32 = 2.0;
pub(super) const TAG_ROW_STRIDE: f32 = TAG_ROW_HEIGHT + TAG_ROW_GAP;
const TAG_LIST_MAX_HEIGHT: f32 = 200.0;

/// One row of the tag picker.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum TagOption {
    /// Creates a tag with this name and adds it to the document.
    Create(String),
    /// Toggles this workspace tag on the document.
    Existing(String),
}

/// Show matching workspace tags. Offer Create when there is no exact match.
pub(super) fn tag_options(store: &DesktopDocStore, query: &str) -> Vec<TagOption> {
    let query = query.trim();
    let needle = query.to_lowercase();
    let mut exact = false;
    let mut options = Vec::new();
    for tag in &store.views().tags {
        let label = &tag.definition.name;
        exact |= label == query;
        if label.to_lowercase().contains(&needle) {
            options.push(TagOption::Existing(tag.definition.id.clone()));
        }
    }
    if !query.is_empty() && !exact {
        options.insert(0, TagOption::Create(query.to_owned()));
    }
    options
}

pub(super) struct TagInput {
    buffer: Utf16ImeBuffer,
    pub(super) focus: PropertyFocusStop,
    focus_on_mount: bool,
    bounds: Option<Bounds<Pixels>>,
    /// Picker row that `Enter` takes.
    highlighted: Option<usize>,
    focused_tag: Option<usize>,
    list_offset: f32,
    shell: Entity<DesktopShellView>,
    picker: WeakEntity<Tags>,
    scroll: WeakEntity<PropertiesScrollState>,
    doc: String,
    workspace: String,
    location: PropertiesLocation,
}

impl Properties {
    pub(super) fn add_tag_button(
        &self,
        picker: &Entity<Tags>,
        scroll: &Entity<PropertiesScrollState>,
        window: &Window,
        app: &App,
    ) -> Stateful<Div> {
        let is_closed = picker.read(app).input.is_none();
        let picker = picker.clone();
        let stop = &scroll.read(app).add_tag;
        let focus = stop.handle.clone();
        let weak_scroll = scroll.downgrade();
        let shell = self.shell.clone();
        let (doc, workspace) = (self.doc.clone(), self.workspace.clone());
        let location = self.location.clone();
        let snapshot = match location {
            PropertiesLocation::Inspector => ui::snap_id!("desktop.inspector.tag.add"),
            PropertiesLocation::PageInformation(_) => ui::snap_id!("desktop.header.info.tag.add"),
            PropertiesLocation::PageHeader => ui::snap_id!("desktop.page_header.tag.add"),
        };
        let toggle = move |window: &mut Window, app: &mut App| {
            let input = if picker.read(app).input.is_none() {
                let weak_picker = picker.downgrade();
                Some(app.new(|app| {
                    TagInput::new(
                        PropertyFocusStop::new(app),
                        shell.clone(),
                        weak_picker,
                        weak_scroll.clone(),
                        doc.clone(),
                        workspace.clone(),
                        location.clone(),
                    )
                }))
            } else {
                focus.focus(window, app);
                None
            };
            picker.update(app, |picker, cx| {
                picker.input = input;
                picker.error = false;
                cx.notify();
            });
        };
        let shell_ref = self.shell.read(app);
        let is_empty = shell_ref
            .state
            .store
            .get_doc(&self.doc)
            .is_none_or(|entry| {
                shell_ref
                    .state
                    .store
                    .views()
                    .defined_doc_tags(&entry.meta.tags)
                    .is_empty()
            });
        let locale = shell_ref.state.locale();
        let label = if is_empty {
            Key::DocPageHeaderEmpty.t(locale)
        } else {
            Key::DocPageHeaderAddTagPill.t(locale)
        };
        let click = toggle.clone();
        let palette = self.palette;
        let can_tab = is_closed && self.accepts_input;
        let trigger = div()
            .id(&stop.handle)
            .snapshot(snapshot, Some(self.location.parent_snapshot()))
            .snapshot_text(label)
            .snapshot_focused(stop.handle.is_focused(window))
            .track_focus(&stop.handle.clone().tab_stop(can_tab))
            .tab_stop(can_tab)
            .relative()
            .flex()
            .items_center()
            .rounded(px(4.0))
            .border(px(PropertyFocusStop::BORDER_WIDTH))
            .border_color(ui::transparent_black())
            .focus_visible(move |style| style.border_color(palette.text_primary))
            .text_size(px(13.0))
            .line_height(px(22.0))
            .text_color(palette.text_muted)
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_color));
        let trigger = if is_empty {
            trigger
                .flex_1()
                .min_w_0()
                .min_h(px(ROW_HEIGHT))
                .px(px(CELL_PADDING - PropertyFocusStop::BORDER_WIDTH))
                .mx(px(-CELL_PADDING))
                .my(px(-CELL_PADDING))
        } else {
            trigger
                .flex_shrink(0.0)
                .justify_center()
                .min_h(px(22.0))
                .px(px(6.0))
                .my(px(-PropertyFocusStop::BORDER_WIDTH))
        };
        trigger
            .child(label)
            .child(stop.measure())
            .on_click(move |_, window, app| click(window, app))
            .on_key_down(move |event, window, app| {
                let key = &event.keystroke;
                if matches!(key.key.as_str(), "enter" | "space" | " ") && !key.modifiers.modified()
                {
                    toggle(window, app);
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
    }
}

impl TagInput {
    pub(super) fn new(
        focus: PropertyFocusStop,
        shell: Entity<DesktopShellView>,
        picker: WeakEntity<Tags>,
        scroll: WeakEntity<PropertiesScrollState>,
        doc: String,
        workspace: String,
        location: PropertiesLocation,
    ) -> Self {
        Self {
            buffer: Utf16ImeBuffer::new(String::new(), false),
            focus,
            focus_on_mount: true,
            bounds: None,
            highlighted: None,
            focused_tag: None,
            list_offset: 0.0,
            shell,
            picker,
            scroll,
            doc,
            workspace,
            location,
        }
    }

    fn palette(&self, cx: &ui::App) -> DesktopPalette {
        crate::palette_for(self.shell.read(cx).state.theme)
    }

    pub(super) fn query(&self) -> &str {
        self.buffer.text()
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut ui::App) {
        self.focus.handle.focus(window, cx);
    }

    fn clear(&mut self, window: &Window) {
        self.buffer = Utf16ImeBuffer::new(String::new(), false);
        self.highlighted = None;
        self.focused_tag = None;
        self.list_offset = 0.0;
        window.notify_text_input_changed(&self.focus.handle);
        window.notify_text_selection_changed(&self.focus.handle);
    }

    fn changed(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.focused_tag = None;
        if self.highlighted.is_some() {
            let count = self.options(cx).len();
            if let Some(index) = self.effective_highlighted(count) {
                self.reveal_candidate(index, count, cx);
            } else {
                self.list_offset = 0.0;
            }
        } else {
            self.list_offset = 0.0;
        }
        window.notify_text_input_changed(&self.focus.handle);
        window.notify_text_selection_changed(&self.focus.handle);
        cx.notify();
        self.notify_picker(cx);
    }

    pub(super) fn effective_highlighted(&self, count: usize) -> Option<usize> {
        let last = count.checked_sub(1)?;
        self.highlighted.map(|index| index.min(last))
    }

    fn reveal_candidate(&mut self, index: usize, count: usize, cx: &mut Context<Self>) {
        let (offset, height) = self.list_viewport(count);
        let top = index as f32 * TAG_ROW_STRIDE;
        self.list_offset = offset.max(top + TAG_ROW_HEIGHT - height).min(top);
        let row_top_in_list = index as f32 * TAG_ROW_STRIDE - self.list_offset;
        if let Some(scroll) = self.scroll.upgrade() {
            scroll.update(cx, |state, cx| {
                if state.reveal_tag_row(row_top_in_list, TAG_ROW_HEIGHT) {
                    cx.notify();
                }
            });
        }
    }

    fn notify_picker(&self, cx: &mut Context<Self>) {
        if let Some(picker) = self.picker.upgrade() {
            picker.update(cx, |_, cx| cx.notify());
        }
    }

    fn options(&self, cx: &Context<Self>) -> Vec<TagOption> {
        let store = &self.shell.read(cx).state.store;
        tag_options(store, self.query())
    }

    pub(super) fn focused_tag(&self, window: &Window) -> Option<usize> {
        self.focused_tag
            .filter(|_| self.focus.handle.is_focused(window))
    }

    pub(super) fn list_viewport(&self, count: usize) -> (f32, f32) {
        let content_height = (count as f32 * TAG_ROW_STRIDE - TAG_ROW_GAP).max(0.0);
        let height = content_height.min(TAG_LIST_MAX_HEIGHT);
        (self.list_offset.min(content_height - height), height)
    }

    pub(super) fn scroll_list(
        &mut self,
        event: &ScrollEvent,
        count: usize,
        cx: &mut Context<Self>,
    ) {
        let (_, dy) = wheel_delta(event, 0.0);
        let (offset, height) = self.list_viewport(count);
        let max = count as f32 * TAG_ROW_STRIDE - TAG_ROW_GAP - height;
        let mut axis = ScrollAxis::new(offset, max);
        if axis.apply(dy) {
            self.list_offset = axis.offset;
            self.notify_picker(cx);
            cx.stop_propagation();
        }
    }

    fn edit_tag(&self, edit: TagEdit, cx: &mut Context<Self>) {
        self.shell.update(cx, |shell, cx| {
            apply_tag_edit(shell, &self.picker, &self.doc, &self.workspace, edit, cx);
        });
    }

    pub(super) fn highlight(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.highlighted != Some(index) || self.focused_tag.is_some() {
            self.highlighted = Some(index);
            self.focused_tag = None;
            self.notify_picker(cx);
        }
    }

    pub(super) fn select(&mut self, option: TagOption, window: &Window, cx: &mut Context<Self>) {
        self.edit_tag(TagEdit::Select(option), cx);
        self.clear(window);
        cx.notify();
    }

    fn attached_tag_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let store = &self.shell.read(cx).state.store;
        let Some(entry) = store.get_doc(&self.doc) else {
            return false;
        };
        let views = store.views();
        let tags: Vec<String> = views
            .defined_doc_tags(&entry.meta.tags)
            .into_iter()
            .map(|tag| tag.definition.id.clone())
            .collect();
        let Some(last) = tags.len().checked_sub(1) else {
            return false;
        };
        let focused = self.focused_tag.filter(|index| *index <= last);
        match key {
            "left" => {
                self.highlighted = None;
                self.focused_tag = Some(focused.map_or(last, |index| index.saturating_sub(1)));
            }
            "right" => {
                self.highlighted = None;
                self.focused_tag = focused
                    .map(|index| index + 1)
                    .filter(|index| *index <= last)
            }
            "backspace" => {
                let tag = tags[focused.unwrap_or(last)].clone();
                self.edit_tag(TagEdit::Remove(tag), cx);
                self.focused_tag = focused.filter(|index| *index < last);
            }
            _ => return false,
        }
        cx.notify();
        self.notify_picker(cx);
        true
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let key = stroke.key.as_str();
        let command = stroke.modifiers.platform || stroke.modifiers.control;
        if self.buffer.composing() {
            match key {
                "escape" => {
                    self.buffer.cancel_preedit();
                    self.changed(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
                "enter" => cx.stop_propagation(),
                _ => {}
            }
            return;
        }

        match key {
            "escape" => {
                if let Some(picker) = self.picker.upgrade() {
                    picker.update(cx, |picker, cx| {
                        picker.input = None;
                        cx.notify();
                    });
                }
                self.location.restore_focus(window, cx);
            }
            "left" | "right" | "backspace"
                if self.buffer.text().is_empty() && self.attached_tag_key(key, cx) => {}
            "up" | "down" => {
                let count = self.options(cx).len();
                self.focused_tag = None;
                let current = self.effective_highlighted(count);
                self.highlighted = count.checked_sub(1).map(|last| match (current, key) {
                    (None, _) => 0,
                    (Some(index), "up") => index.saturating_sub(1),
                    (Some(index), _) => (index + 1).min(last),
                });
                if let Some(index) = self.effective_highlighted(count) {
                    self.reveal_candidate(index, count, cx);
                }
                cx.notify();
                self.notify_picker(cx);
            }
            "enter" => {
                if self.highlighted.is_some() {
                    let options = self.options(cx);
                    if let Some(option) = self
                        .effective_highlighted(options.len())
                        .and_then(|index| options.into_iter().nth(index))
                    {
                        self.select(option, window, cx);
                    }
                }
            }
            "c" | "x" if command => {
                let selection = self.buffer.selected_text();
                if !selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(selection.to_owned()));
                    if key == "x" {
                        self.buffer.replace(None, "");
                        self.changed(window, cx);
                    }
                }
            }
            "v" if command => {
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    // Web clipboard events deliver text through the input handler.
                    return;
                };
                self.buffer.replace(None, &text);
                self.changed(window, cx);
            }
            _ if self
                .buffer
                .key_with_word(
                    key,
                    stroke.modifiers.shift,
                    command,
                    stroke.modifiers.alt
                        || (stroke.modifiers.control && !stroke.modifiers.platform),
                )
                .is_some() =>
            {
                self.changed(window, cx);
            }
            _ if command => {}
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn placeholder(&self, cx: &ui::App) -> &'static str {
        Key::DocPageHeaderSearchOrCreateTag.t(self.shell.read(cx).state.locale())
    }

    fn line(
        &self,
        bounds: Bounds<Pixels>,
        palette: DesktopPalette,
        placeholder: &str,
        window: &Window,
    ) -> InputLine {
        InputLine::new(&self.buffer, placeholder, bounds, palette, window)
    }
}

impl Render for TagInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Set focus after the shell renders the dialog focus scope.
        if std::mem::take(&mut self.focus_on_mount) {
            self.focus.handle.focus(window, cx);
            window.request_virtual_keyboard();
        }
        let snapshot = match self.location {
            PropertiesLocation::Inspector => ui::snap_id!("desktop.inspector.tag.input"),
            PropertiesLocation::PageInformation(_) => ui::snap_id!("desktop.header.info.tag.input"),
            PropertiesLocation::PageHeader => ui::snap_id!("desktop.page_header.tag.input"),
        };
        let (selection, _) = self.buffer.shown_selection();
        let marked = self.buffer.marked_range();
        let entity = cx.entity();
        let layout_entity = entity.clone();
        let tab_stop = self.focus.enabled.get();
        let focus = self.focus.effective_handle();
        let palette = self.palette(cx);
        let placeholder = self.placeholder(cx);
        let shown_text = if self.buffer.text().is_empty() && marked.is_none() {
            placeholder.to_owned()
        } else {
            self.buffer.display_text()
        };
        let line_focus = focus.clone();
        div()
            .id(&self.focus.handle)
            .snapshot(snapshot, Some(self.location.parent_snapshot()))
            .snapshot_text(shown_text)
            .snapshot_focused(focus.is_focused(window))
            .track_focus(&focus)
            .tab_stop(tab_stop)
            .child(self.focus.measure())
            .relative()
            .w_full()
            .h(px(28.0))
            .rounded(px(6.0))
            .border(px(PropertyFocusStop::BORDER_WIDTH))
            .border_color(palette.border)
            .bg(palette.bg_canvas)
            .cursor(ui::CursorStyle::IBeam)
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let field = layout_entity.read(cx);
                        field.line(bounds, field.palette(cx), field.placeholder(cx), window)
                    },
                    move |bounds, layout, window, cx| {
                        entity.update(cx, |field, _| field.bounds = Some(bounds));
                        if tab_stop {
                            window.handle_input(
                                &line_focus,
                                ElementInputHandler::new(bounds, entity),
                                cx,
                            );
                        }
                        layout.paint(
                            selection.clone(),
                            marked.clone(),
                            line_focus.is_focused(window),
                            palette,
                            window,
                            cx,
                        );
                    },
                )
                .absolute()
                .top(px(5.0))
                .bottom(px(5.0))
                .left(px(8.0))
                .right(px(8.0)),
            )
            .overflow_hidden()
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                    this.focus(window, cx);
                    if this.focused_tag.take().is_some() {
                        this.notify_picker(cx);
                    }
                    if let Some(bounds) = this.bounds {
                        let palette = this.palette(cx);
                        let placeholder = this.placeholder(cx);
                        let index = this
                            .line(bounds, palette, placeholder, window)
                            .index_at_x(event.position.x);
                        this.buffer.unmark();
                        this.buffer.move_caret(index, event.modifiers.shift);
                        window.notify_text_selection_changed(&this.focus.handle);
                        cx.notify();
                    }
                    window.request_virtual_keyboard();
                    cx.stop_propagation();
                }),
            )
    }
}

impl EntityInputHandler for TagInput {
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
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.mark(range, text, selected);
        self.changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let palette = self.palette(cx);
        let placeholder = self.placeholder(cx);
        Some(
            self.line(bounds, palette, placeholder, window)
                .range_bounds(range),
        )
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.bounds?;
        let palette = self.palette(cx);
        let placeholder = self.placeholder(cx);
        bounds.contains(&position).then(|| {
            self.line(bounds, palette, placeholder, window)
                .index_at_x(position.x)
        })
    }
}

#[cfg(test)]
mod tests {
    use affine_i18n::Key;
    use ui::{AnyWindowHandle, Keystroke, point, px};
    use ui_i18n::Locale;
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, DocInspectorTab, editor_host::tests::open_test_shell};

    #[test]
    fn backspace_on_an_empty_query_keeps_the_highlighted_candidate_for_enter() {
        const DOC: &str = "doc-sync";
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.open_doc_in_active_pane(DOC);
        state.inspector_tab = Some(DocInspectorTab::Info);
        let (_, app, handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        let tags = || {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        shell
                            .state
                            .store
                            .get_doc(DOC)
                            .map_or(0, |e| e.meta.tags.len())
                    })
                    .expect("desktop view")
            })
        };
        let add = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window.frame_snapshot().elements["desktop.inspector.tag.add"].bounds
                })
                .expect("desktop view")
        });
        window.simulate_click(point(
            px(add.x + add.width / 2.0),
            px(add.y + add.height / 2.0),
        ));
        window.request_frame();
        let key = |key: &'static str| {
            app.update(|cx| {
                AnyWindowHandle::from(handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
                    })
                    .expect("desktop window");
            });
            window.request_frame();
        };
        let attached = tags();
        assert!(attached > 0);
        key("down");
        key("down");
        key("backspace");
        assert_eq!(tags(), attached - 1);
        key("enter");
        assert_eq!(tags(), attached);
    }

    #[test]
    fn inline_tag_picker_and_options_stay_within_inspector_and_page_info_bounds() {
        const DOC: &str = "doc-sync";
        for (in_dialog, vp_w, vp_h, label) in [
            (false, 1280_u32, 800_u32, "inspector-320"),
            (false, 280, 800, "inspector-280"),
            (false, 248, 800, "inspector-248"),
            (true, 640, 400, "pageinfo-640"),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.open_doc_in_active_pane(DOC);
            state.inspector_tab = (!in_dialog).then_some(DocInspectorTab::Info);
            let (_, app, handle, window) = open_test_shell(state, vp_w, vp_h);
            window.request_frame();

            let click_id = |id: &str| {
                let bounds = app.update(|cx| {
                    handle
                        .update(cx, |_, win, _| {
                            win.frame_snapshot()
                                .elements
                                .get(id)
                                .unwrap_or_else(|| panic!("{label}: missing {id}"))
                                .bounds
                        })
                        .expect("desktop view")
                });
                window.simulate_click(point(
                    px(bounds.x + bounds.width * 0.5),
                    px(bounds.y + bounds.height * 0.5),
                ));
                window.request_frame();
            };

            let prefix = if in_dialog {
                click_id("desktop.topbar.more");
                click_id("desktop.header.menu.doc_info");
                "desktop.header.info"
            } else {
                "desktop.inspector"
            };
            click_id(&format!("{prefix}.tag.add"));

            let snap = app.update(|cx| {
                handle
                    .update(cx, |_, win, _| win.frame_snapshot().clone())
                    .expect("desktop view")
            });
            let list = snap.elements[&format!("{prefix}.tag.list")].bounds;
            let opt_prefix = format!("{prefix}.tag.option.");
            let opt = snap
                .elements
                .iter()
                .find(|(id, _)| id.starts_with(&opt_prefix))
                .map(|(_, el)| el.bounds)
                .unwrap_or_else(|| panic!("{label}: missing candidate option in {prefix}"));
            assert!(
                list.x >= 0.0 && list.x + list.width <= vp_w as f32 - 8.0 + 0.5,
                "{label}: tag list={list:?} overflowed viewport {vp_w}"
            );
            assert!(
                opt.x >= list.x - 0.5 && opt.x + opt.width <= list.x + list.width + 0.5,
                "{label}: tag option={opt:?} exceeded tag list={list:?}"
            );
            if in_dialog {
                let card = snap.elements["desktop.header.dialog"].bounds;
                assert!(
                    list.x + list.width <= card.x + card.width - 8.0 + 0.5,
                    "{label}: tag list={list:?} exceeded dialog card={card:?}"
                );
            }
        }
    }

    #[test]
    fn empty_tags_row_renders_muted_localized_placeholder_aligned_with_dates() {
        const DOC: &str = "doc-sync";
        for (theme, lang) in [
            (ThemeMode::Light, "en"),
            (ThemeMode::Dark, "en"),
            (ThemeMode::Light, "zh-Hans"),
            (ThemeMode::Dark, "ja"),
            (ThemeMode::Light, "de"),
        ] {
            let locale = Locale::parse(lang);
            let palette = crate::palette_for(theme);
            for in_dialog in [false, true] {
                let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
                state.display_language = lang.into();
                state.open_doc_in_active_pane(DOC);
                state.store.docs.get_mut(DOC).unwrap().meta.tags.clear();
                state.inspector_tab = (!in_dialog).then_some(DocInspectorTab::Info);
                let (_, app, handle, window) = open_test_shell(state, 1280, 800);
                window.request_frame();

                let click_id = |id: &str| {
                    let bounds = app.update(|cx| {
                        handle
                            .update(cx, |_, win, _| win.frame_snapshot().elements[id].bounds)
                            .expect("desktop view")
                    });
                    window.simulate_click(point(
                        px(bounds.x + bounds.width * 0.5),
                        px(bounds.y + bounds.height * 0.5),
                    ));
                    window.request_frame();
                };

                let prefix = if in_dialog {
                    click_id("desktop.topbar.more");
                    click_id("desktop.header.menu.doc_info");
                    "desktop.header.info"
                } else {
                    "desktop.inspector"
                };

                let (tag_bounds, tag_text, created_bounds, updated_bounds, glyph_color, image) =
                    app.update(|cx| {
                        handle
                            .update(cx, |_, win, _| {
                                let snap = win.frame_snapshot();
                                let tag = &snap.elements[&format!("{prefix}.tag.add")];
                                let created =
                                    snap.elements[&format!("{prefix}.value.createdAt")].bounds;
                                let updated =
                                    snap.elements[&format!("{prefix}.value.updatedAt")].bounds;
                                let glyph_color = win
                                    .rendered_scene()
                                    .monochrome_sprites
                                    .iter()
                                    .rev()
                                    .find(|sprite| {
                                        let c = sprite.bounds.center();
                                        c.x.0 >= tag.bounds.x
                                            && c.x.0 <= tag.bounds.right()
                                            && c.y.0 >= tag.bounds.y
                                            && c.y.0 <= tag.bounds.bottom()
                                    })
                                    .map(|sprite| sprite.color);
                                let image = win.render_to_image().expect("properties frame");
                                (
                                    tag.bounds,
                                    tag.text.clone(),
                                    created,
                                    updated,
                                    glyph_color,
                                    image,
                                )
                            })
                            .expect("desktop view")
                    });

                assert_eq!(
                    tag_text.as_deref(),
                    Some(Key::DocPageHeaderEmpty.t(locale)),
                    "{theme:?} {lang} {prefix}: empty tags label"
                );
                assert!(
                    (tag_bounds.x - created_bounds.x).abs() <= 0.5
                        && (tag_bounds.x - updated_bounds.x).abs() <= 0.5,
                    "{theme:?} {lang} {prefix}: tag={tag_bounds:?} must align with created={created_bounds:?} and updated={updated_bounds:?}"
                );
                if !in_dialog {
                    assert_eq!(
                        glyph_color,
                        Some(palette.text_muted),
                        "{theme:?} {lang} {prefix}: empty tags placeholder must use text_muted"
                    );
                }

                // Verify rendered glyph ink left alignment and muted contrast against Created.
                let is_dark = matches!(theme, ThemeMode::Dark);
                let bg = *image.get_pixel(
                    (tag_bounds.right().floor() as u32).saturating_sub(2),
                    (tag_bounds.y + tag_bounds.height * 0.5).round() as u32,
                );
                let sample_ink = |bounds: ui::SnapshotRect| {
                    let (x0, y0, x1, y1) = (
                        bounds.x.ceil() as u32 + 1,
                        bounds.y.ceil() as u32 + 1,
                        bounds.right().floor() as u32 - 1,
                        bounds.bottom().floor() as u32 - 1,
                    );
                    let mut min_x = u32::MAX;
                    let mut peak_luma = if is_dark { 0u8 } else { 255u8 };
                    for y in y0..y1 {
                        for x in x0..x1 {
                            let p = image.get_pixel(x, y);
                            let diff = p[0]
                                .abs_diff(bg[0])
                                .max(p[1].abs_diff(bg[1]))
                                .max(p[2].abs_diff(bg[2]));
                            if diff >= 24 {
                                min_x = min_x.min(x);
                                let luma = p[0];
                                peak_luma = if is_dark {
                                    peak_luma.max(luma)
                                } else {
                                    peak_luma.min(luma)
                                };
                            }
                        }
                    }
                    (min_x, peak_luma)
                };
                let (tag_ink_x, tag_peak) = sample_ink(tag_bounds);
                let (created_ink_x, created_peak) = sample_ink(created_bounds);
                assert!(
                    tag_ink_x != u32::MAX && created_ink_x != u32::MAX,
                    "{theme:?} {lang} {prefix}: missing rendered ink (tag={tag_ink_x}, created={created_ink_x})"
                );
                assert!(
                    tag_ink_x.abs_diff(created_ink_x) <= 2,
                    "{theme:?} {lang} {prefix}: rendered ink x tag={tag_ink_x} vs created={created_ink_x}"
                );
                if is_dark {
                    assert!(
                        tag_peak + 15 < created_peak,
                        "{theme:?} {lang} {prefix}: dark empty tag ink {tag_peak} must be dimmer than primary {created_peak}"
                    );
                } else {
                    assert!(
                        tag_peak > created_peak + 15,
                        "{theme:?} {lang} {prefix}: light empty tag ink {tag_peak} must be lighter than primary {created_peak}"
                    );
                }

                // Clicking the empty placeholder opens the localized tag search field.
                click_id(&format!("{prefix}.tag.add"));
                let input_text = app.update(|cx| {
                    handle
                        .update(cx, |_, win, _| {
                            win.frame_snapshot().elements[&format!("{prefix}.tag.input")]
                                .text
                                .clone()
                        })
                        .expect("desktop view")
                });
                assert_eq!(
                    input_text.as_deref(),
                    Some(Key::DocPageHeaderSearchOrCreateTag.t(locale)),
                    "{theme:?} {lang} {prefix}: tag search placeholder"
                );
            }
        }

        // Attached tags keep the localized add pill instead of showing Empty next to tags.
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.display_language = "zh-Hans".into();
        state.open_doc_in_active_pane(DOC);
        state.inspector_tab = Some(DocInspectorTab::Info);
        let (_, app, handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        let text = app.update(|cx| {
            handle
                .update(cx, |_, win, _| {
                    win.frame_snapshot().elements["desktop.inspector.tag.add"]
                        .text
                        .clone()
                })
                .expect("desktop view")
        });
        assert_eq!(
            text.as_deref(),
            Some(Key::DocPageHeaderAddTagPill.t(Locale::ZhHans))
        );
    }

    #[test]
    fn backspace_removes_duplicate_tag_ids_in_one_keystroke() {
        const DOC: &str = "doc-sync";
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
        state.open_doc_in_active_pane(DOC);
        state.inspector_tab = Some(DocInspectorTab::Info);
        state.store.docs.get_mut(DOC).expect("doc").meta.tags = vec!["rust".into(), "rust".into()];
        state.store.touch_meta();
        let (_, app, handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        let add = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window.frame_snapshot().elements["desktop.inspector.tag.add"].bounds
                })
                .expect("desktop view")
        });
        window.simulate_click(point(
            px(add.x + add.width / 2.0),
            px(add.y + add.height / 2.0),
        ));
        window.request_frame();
        app.update(|cx| {
            AnyWindowHandle::from(handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse("backspace").expect("key"), cx);
                })
                .expect("desktop window");
        });
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert!(
                        shell
                            .state
                            .store
                            .get_doc(DOC)
                            .expect("doc")
                            .meta
                            .tags
                            .is_empty()
                    );
                })
                .expect("desktop view")
        });
    }
}
