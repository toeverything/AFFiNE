use std::{collections::HashMap, ops::Range, time::Duration};

use blocksuite_editor::inline_input::{Utf16ImeBuffer, sanitize_input, utf16_len, utf16_to_byte};
use ui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, Entity, EntityId, FocusHandle,
    FontWeight, Global, Hsla, InteractiveElement, IntoElement, KeyDownEvent, Modifiers,
    MouseDownEvent, ParentElement, Pixels, Point, RenderOnce, ShapedLine, SharedString, Styled,
    Task, TextAlign, TextRun, UTF16Selection, Window, canvas, div, fill, point, px, size,
};

use crate::{
    DesktopPalette, DesktopRoute, palette_for,
    quick_search::{QUICK_SEARCH_HEIGHT, QuickCommandId, QuickSearchItem},
    theme_shadow,
};

use super::{DesktopShellView, SPLIT_BREAKPOINT, interaction::modal_size};

struct SearchLine {
    line: ShapedLine,
    bounds: Bounds<Pixels>,
    origin: Point<Pixels>,
}

impl SearchLine {
    fn new(
        text: SharedString,
        caret: usize,
        bounds: Bounds<Pixels>,
        color: Hsla,
        window: &Window,
    ) -> Self {
        let mut font = ui::font(ui_tokens::FONT_SANS);
        font.fallbacks = Some(blocksuite_editor::default_font_fallbacks());
        let run = TextRun {
            len: text.len(),
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(
            text,
            px(ui_tokens::TYPOGRAPHY.font_h6_px),
            &[run],
            None,
        );
        let caret_x = line.x_for_index(utf16_to_byte(&line.text, caret));
        let room = (bounds.size.width - px(1.0)).max(px(0.0));
        let scroll = (caret_x - room).max(px(0.0));
        let origin = point(bounds.origin.x - scroll, bounds.origin.y);
        Self {
            line,
            bounds,
            origin,
        }
    }

    fn index_at_x(&self, x: Pixels) -> usize {
        let x = x.clamp(self.bounds.origin.x, self.bounds.right());
        let byte = self.line.closest_index_for_x(x - self.origin.x);
        utf16_len(&self.line.text[..byte])
    }

    fn bounds_for_range(&self, range: Range<usize>) -> Bounds<Pixels> {
        let x_at = |offset| {
            self.origin.x
                + self
                    .line
                    .x_for_index(utf16_to_byte(&self.line.text, offset))
        };
        let (start, end) = (x_at(range.start), x_at(range.end));
        let min_x = self.bounds.origin.x;
        let max_x = self.bounds.right();
        let left = start.min(end).clamp(min_x, (max_x - px(1.0)).max(min_x));
        let right = end.max(start).max(left + px(1.0)).min(max_x);
        Bounds::new(
            point(left, self.origin.y),
            size(right - left, self.bounds.size.height),
        )
    }
}

impl DesktopShellView {
    pub(crate) fn show_toast(&self, message: &'static str, cx: &mut Context<Self>) {
        show_shell_toast(message, cx);
    }

    /// Open Quick Search with the keyboard focus in its search field.
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.open_quick_search();
        self.sync_search_input();
        self.update_shell_focus(Some(self.quick_search_focus.clone()), window, cx);
        cx.notify();
    }

    pub(crate) fn open_search_result(
        &mut self,
        doc_id: &str,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if split {
            self.state.open_doc_in_split(doc_id);
        } else {
            self.state.open_doc_in_active_pane(doc_id);
        }
        self.finish_search(true, window, cx);
    }

    pub(crate) fn run_search_command(
        &mut self,
        command: QuickCommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use affine_store::directory::DocMode;

        let readonly = self.is_workspace_readonly();
        let navigated = match command {
            QuickCommandId::NewPage => {
                !readonly && !self.state.create_new_doc(DocMode::Page).is_empty()
            }
            QuickCommandId::NewEdgeless => {
                !readonly && !self.state.create_new_doc(DocMode::Edgeless).is_empty()
            }
            // A read-only workspace opens the journal of today only when it exists.
            QuickCommandId::OpenTodayJournal => {
                (!readonly || self.state.journal_doc_id(&self.state.today_date).is_some())
                    && !self.state.open_today_journal().is_empty()
            }
            QuickCommandId::ColorMode(mode) => {
                let before = (self.state.default_doc_mode, self.state.theme_preference);
                self.state.set_theme_preference(mode);
                self.save_preferences(before);
                false
            }
            QuickCommandId::FilterDocsByTag => {
                self.enter_tag_filter_mode(window, cx);
                return;
            }
            QuickCommandId::SetPageWidth(width) => {
                if let Some(doc_id) = self.state.split.active().active_route().doc_id() {
                    let doc_id = doc_id.to_owned();
                    self.apply_doc_page_width(&doc_id, width, cx);
                }
                false
            }
            QuickCommandId::ToggleSidebar => {
                self.state.sidebar.toggle_open();
                false
            }
        };
        self.finish_search(navigated, window, cx);
    }

    fn finish_search(&mut self, close_drawer: bool, window: &mut Window, cx: &mut Context<Self>) {
        if close_drawer && self.docked_sidebar_open.is_some() {
            self.state.sidebar.open = false;
        }
        self.modal_return_focus = Some(self.focus_handle.clone());
        self.dismiss_modal(window, cx);
    }

    pub(super) fn sync_search_input(&mut self) {
        let qs = &mut self.state.quick_search;
        if qs.open && self.search_input.display_text() != qs.query {
            qs.query = sanitize_input(&qs.query, false);
            self.search_input = Utf16ImeBuffer::new(qs.query.clone(), false);
        }
    }

    fn search_line(&self, bounds: Bounds<Pixels>, window: &Window) -> SearchLine {
        let (selection, reversed) = self.search_input.shown_selection();
        SearchLine::new(
            self.search_input.display_text().into(),
            if reversed {
                selection.start
            } else {
                selection.end
            },
            bounds,
            Hsla::default(),
            window,
        )
    }

    pub(crate) fn click_search_input(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.quick_search_focus, cx);
        if let Some(bounds) = self.state.quick_search.text_bounds {
            let index = self
                .search_line(bounds, window)
                .index_at_x(event.position.x);
            self.search_input.unmark();
            self.search_input.move_caret(index, event.modifiers.shift);
            self.search_input_changed(window, cx);
        }
        window.request_virtual_keyboard();
    }

    fn search_input_changed(&mut self, window: &Window, cx: &mut Context<Self>) {
        let text = self.search_input.display_text();
        if text != self.state.quick_search.query {
            self.state.quick_search.set_query(text);
            // The block search reads the local store, so it gets the edits that wait for the
            // next timed save first.
            if self.local.is_some() {
                self.save_mounted_local_media(cx, true);
            }
            self.query_search_blocks(cx);
            window.notify_text_input_changed(&self.quick_search_focus);
        }
        window.notify_text_selection_changed(&self.quick_search_focus);
        cx.notify();
    }

    pub(crate) fn enter_tag_filter_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.quick_search.enter_tag_filter_mode();
        self.reset_search_input_field(window, cx);
    }

    pub(crate) fn exit_tag_filter_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.quick_search.exit_tag_filter_mode();
        self.reset_search_input_field(window, cx);
    }

    fn reset_search_input_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let changed = !self.search_input.display_text().is_empty() || self.search_input.composing();
        self.search_input = Utf16ImeBuffer::new(String::new(), false);
        window.focus(&self.quick_search_focus, cx);
        if changed {
            window.notify_text_input_changed(&self.quick_search_focus);
        }
        window.notify_text_selection_changed(&self.quick_search_focus);
        cx.notify();
    }

    pub(super) fn handle_search_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        let command = modifiers.platform || modifiers.control;
        if key == "escape" {
            if self.search_input.composing() {
                self.search_input.cancel_preedit();
                self.search_input_changed(window, cx);
            } else if self.state.quick_search.tag_filter_mode {
                self.exit_tag_filter_mode(window, cx);
            } else {
                self.dismiss_modal(window, cx);
            }
            return true;
        }
        let refocus = !self.quick_search_focus.is_focused(window);
        if refocus {
            window.focus(&self.quick_search_focus, cx);
        }
        if self.search_input.composing() {
            return refocus;
        }
        if key == "backspace"
            && !command
            && !modifiers.alt
            && self.state.quick_search.tag_filter_mode
            && self.state.quick_search.query.is_empty()
        {
            self.exit_tag_filter_mode(window, cx);
            return true;
        }

        match key {
            "up" | "down" => {
                let qs = &mut self.state.quick_search;
                let items = qs.items_with_split(&self.state.store, &self.state.split);
                qs.move_selection(if key == "up" { -1 } else { 1 }, items.len());
                let vw = window.viewport_size().width.into();
                let vh = window.viewport_size().height.into();
                qs.reveal_selection(&items, vw, vh, modal_size(vw, vh, QUICK_SEARCH_HEIGHT).1);
                cx.notify();
            }
            "enter" => {
                let qs = &self.state.quick_search;
                let items = qs.items_with_split(&self.state.store, &self.state.split);
                let index = qs.selected_index.min(items.len().saturating_sub(1));
                if let Some(item) = items.into_iter().nth(index) {
                    self.submit_search_item(item, modifiers, window, cx);
                }
            }
            "c" | "x" if command => {
                let selected = self.search_input.selected_text();
                if !selected.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(selected.to_string()));
                    if key == "x" {
                        self.search_input.replace(None, "");
                        self.search_input_changed(window, cx);
                    }
                }
            }
            "v" if command => return refocus,
            _ => {
                if self
                    .search_input
                    .key_with_word(
                        key,
                        modifiers.shift,
                        command,
                        modifiers.alt || (modifiers.control && !modifiers.platform),
                    )
                    .is_some()
                {
                    self.search_input_changed(window, cx);
                } else if refocus
                    && !command
                    && let Some(text) = &event.keystroke.key_char
                {
                    // The previous editor owns the input handler until the next draw.
                    self.search_input.replace(None, text);
                    self.search_input_changed(window, cx);
                } else {
                    return event.keystroke.key_char.is_none() || command;
                }
            }
        }
        true
    }

    pub(crate) fn submit_search_item(
        &mut self,
        item: QuickSearchItem,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_editors(cx);
        let wide = window.viewport_size().width >= px(SPLIT_BREAKPOINT);
        match item {
            QuickSearchItem::Doc { doc_id, .. } => {
                if modifiers.shift {
                    self.dismiss_modal(window, cx);
                    self.state.open_peek_view_with_mode(&doc_id, None);
                } else if modifiers.platform || modifiers.control {
                    #[cfg(target_arch = "wasm32")]
                    if self.state.web_chrome {
                        self.save_local_workspaces();
                        let url = playground::BlockLink::document_url(
                            "",
                            &self.state.store.active_workspace().id,
                            &doc_id,
                            None,
                            &[] as &[&str],
                            &[] as &[&str],
                            true,
                        );
                        crate::wasm_entry::open_document_tab(&url, "_blank", "noopener");
                        self.dismiss_modal(window, cx);
                        return;
                    }
                    self.state.open_header_doc_in_new_tab(&doc_id);
                    self.modal_return_focus = Some(self.focus_handle.clone());
                    self.dismiss_modal(window, cx);
                } else if modifiers.alt && wide {
                    self.open_search_result(&doc_id, true, window, cx);
                } else {
                    self.state.navigate_active_pane(DesktopRoute::Doc(doc_id));
                    self.state.split.sync_app_tab();
                    if self.docked_sidebar_open.is_some() {
                        self.state.sidebar.open = false;
                    }
                    self.modal_return_focus = Some(self.focus_handle.clone());
                    self.dismiss_modal(window, cx);
                }
            }
            QuickSearchItem::Block { hit, .. } => {
                if self.open_search_block(&hit.doc_id, &hit.block_id, cx) {
                    self.finish_search(true, window, cx);
                } else {
                    self.open_search_result(&hit.doc_id, false, window, cx);
                }
            }
            QuickSearchItem::Command(command) => self.submit_search_command(command, window, cx),
            group => {
                self.state.open_search_group(group, false);
                if self.docked_sidebar_open.is_some() {
                    self.state.sidebar.open = false;
                }
                self.modal_return_focus = Some(self.peek_focus.active_pane_focus.clone());
                self.dismiss_modal(window, cx);
            }
        }
    }
}

pub(crate) fn search_input_handler(
    input: &Utf16ImeBuffer,
    focus: FocusHandle,
    palette: DesktopPalette,
    entity: ui::Entity<DesktopShellView>,
) -> impl IntoElement + use<> {
    let shown = input.display_text().into();
    let (selection, reversed) = input.shown_selection();
    let caret = if reversed {
        selection.start
    } else {
        selection.end
    };
    canvas(
        move |bounds, window, _| {
            SearchLine::new(shown, caret, bounds, palette.text_primary, window)
        },
        move |bounds, layout, window, cx| {
            entity.update(cx, |view, _| {
                view.state.quick_search.text_bounds = Some(bounds);
            });
            window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);

            if !selection.is_empty() {
                let byte_range = utf16_to_byte(&layout.line.text, selection.start)
                    ..utf16_to_byte(&layout.line.text, selection.end);
                for rect in layout.line.selection_rects_for_range(byte_range) {
                    let origin = point(layout.origin.x + rect.origin.x, bounds.origin.y);
                    window.paint_quad(fill(
                        Bounds::new(origin, size(rect.size.width, bounds.size.height)),
                        palette.accent_soft,
                    ));
                }
            }
            let _ = layout.line.paint(
                layout.origin,
                bounds.size.height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            if selection.is_empty() {
                window.paint_quad(fill(layout.bounds_for_range(caret..caret), palette.accent));
            }
        },
    )
    .absolute()
    .inset_0()
}

impl ui::EntityInputHandler for DesktopShellView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (text, range) = self.search_input.text_for_range(range);
        *adjusted_range = Some(range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (range, reversed) = self.search_input.shown_selection();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.search_input.marked_range()
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.quick_search.open {
            self.search_input.unmark();
            self.search_input_changed(window, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.quick_search.open {
            self.search_input.replace(range, text);
            self.search_input_changed(window, cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.quick_search.open {
            self.search_input.mark(range, text, selection);
            self.search_input_changed(window, cx);
        }
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.state.quick_search.open.then(|| {
            self.search_line(bounds, window)
                .bounds_for_range(range_utf16)
        })
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.state.quick_search.text_bounds?;
        (self.state.quick_search.open && bounds.contains(&point))
            .then(|| self.search_line(bounds, window).index_at_x(point.x))
    }
}

struct ShellToast {
    generation: u64,
    message: &'static str,
    _timer: Task<()>,
}

#[derive(Default)]
struct ShellToasts(HashMap<EntityId, ShellToast>);

impl Global for ShellToasts {}

pub(super) fn show_shell_toast(message: &'static str, cx: &mut Context<DesktopShellView>) {
    let entity = cx.entity_id();
    let generation = cx
        .has_global::<ShellToasts>()
        .then(|| cx.global::<ShellToasts>().0.get(&entity))
        .flatten()
        .map_or(1, |t| t.generation + 1);
    let _timer = cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(2_200))
            .await;
        let _ = this.update(cx, |_, cx| {
            let toasts = &mut cx.default_global::<ShellToasts>().0;
            if toasts
                .get(&entity)
                .is_some_and(|t| t.generation == generation)
            {
                toasts.remove(&entity);
                cx.notify();
            }
        });
    });
    cx.default_global::<ShellToasts>().0.insert(
        entity,
        ShellToast {
            generation,
            message,
            _timer,
        },
    );
    cx.notify();
}

pub(super) struct ShellToastOverlay(pub(super) Entity<DesktopShellView>);

impl RenderOnce for ShellToastOverlay {
    fn render(self, _: &mut Window, app: &mut App) -> impl IntoElement {
        let Some(message) = app
            .has_global::<ShellToasts>()
            .then(|| app.global::<ShellToasts>())
            .and_then(|t| t.0.get(&self.0.entity_id()))
            .map(|t| t.message)
        else {
            return div().into_any_element();
        };
        let theme = self.0.read(app).state.theme;
        let palette = palette_for(theme);
        let toast = div()
            .id("workbench-toast")
            .snapshot("desktop.workbench.toast", Some("desktop.shell.root"))
            .snapshot_text(message)
            .h(px(34.0))
            .px(px(12.0))
            .rounded(px(8.0))
            .bg(palette.bg_elevated)
            .border_1()
            .border_color(palette.border)
            .shadow(theme_shadow(theme, "--affine-toolbar-shadow"))
            .flex()
            .items_center()
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_primary)
            .occlude()
            .child(message);
        div()
            .absolute()
            .bottom(px(16.0))
            .left_0()
            .w_full()
            .flex()
            .justify_center()
            .child(toast)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use ui::{
        AnyWindowHandle, AppContext, Application, ApplicationHandle, HeadlessPlatform,
        HeadlessWindow, Keystroke, PlatformInputHandler, PlatformWindow, WindowBounds,
        WindowHandle, WindowOptions,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, register_desktop_fonts};

    struct TestShell {
        app: ApplicationHandle,
        handle: WindowHandle<DesktopShellView>,
        window: HeadlessWindow,
        platform: Rc<HeadlessPlatform>,
    }

    impl TestShell {
        fn new(width: u32, height: u32) -> Self {
            let platform = HeadlessPlatform::new(width, height, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            let state =
                                DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
                            DesktopShellView::new(state, cx)
                        })
                    },
                )
                .expect("desktop window")
            });
            let window = platform
                .windows()
                .into_iter()
                .next()
                .expect("headless window");
            let shell = Self {
                app,
                handle,
                window,
                platform,
            };
            shell.frame();
            shell
        }

        fn frame(&self) {
            self.window.request_frame();
            self.platform.run_until_parked();
        }

        fn shell<T>(
            &self,
            f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
        ) -> T {
            self.app
                .update(|cx| self.handle.update(cx, f).expect("desktop view"))
        }

        fn click(&self, id: &str) {
            let pos = self.shell(|_, window, _| {
                let b = window.frame_snapshot().elements[id].bounds;
                point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
            });
            self.window.simulate_click(pos);
            self.frame();
        }

        fn key(&self, key: &'static str) {
            self.app.update(|cx| {
                AnyWindowHandle::from(self.handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
                    })
                    .expect("desktop window");
            });
            self.frame();
        }

        fn input<T>(&self, f: impl FnOnce(&mut PlatformInputHandler) -> T) -> T {
            let mut window = self.window.clone();
            let mut handler = window.take_input_handler().expect("search input handler");
            let out = f(&mut handler);
            window.set_input_handler(handler);
            self.frame();
            out
        }

        fn active_document_update(&self) -> Vec<u8> {
            self.shell(|shell, _, cx| {
                let pane = shell.state.split.active();
                let doc_id = pane.active_route().doc_id().expect("open document");
                shell
                    .editor_host()
                    .pane_entity(pane.id)
                    .expect("mounted editor")
                    .read(cx)
                    .document()
                    .workspace
                    .page(doc_id)
                    .expect("editor session")
                    .encode_update_v1()
                    .expect("document update")
            })
        }
    }

    #[test]
    fn quick_search_hit_testing_and_ime_bounds_follow_the_shaped_utf16_line() {
        let app = TestShell::new(1100, 780);
        app.click("desktop.sidebar.quick_search");

        for (text, offsets) in [("ab中文cd", [0, 2, 3, 4, 6]), ("ab🚀cd", [0, 2, 4, 5, 6])] {
            app.input(|handler| handler.replace_text_in_range(Some(0..6), text));
            app.input(|handler| {
                let mut previous_x = None;
                for offset in offsets {
                    let b = handler
                        .bounds_for_range(offset..offset)
                        .expect("caret bounds");
                    assert!(previous_x.is_none_or(|x| b.origin.x > x));
                    assert_eq!(handler.character_index_for_point(b.origin), Some(offset));
                    previous_x = Some(b.origin.x);
                }
                let start = handler.bounds_for_range(0..0).expect("first caret");
                let end = handler.bounds_for_range(4..4).expect("fourth caret");
                let range = handler.bounds_for_range(0..4).expect("range bounds");
                assert_eq!(range.origin, start.origin);
                assert_eq!(range.right(), end.origin.x);
                assert_eq!(range.size.height, end.size.height);
                assert_eq!(
                    handler
                        .character_index_for_point(point(start.origin.x, start.origin.y - px(1.0))),
                    None
                );
                if text.contains('🚀') {
                    assert_eq!(
                        handler.bounds_for_range(3..3),
                        handler.bounds_for_range(2..2)
                    );
                }
            });
        }

        app.input(|handler| handler.replace_text_in_range(Some(0..6), "ab中文cd"));
        // The caret must follow the 18 px text that the Quick Search modal paints.
        let advance = app.input(|handler| {
            let start = handler.bounds_for_range(0..0).expect("first caret");
            let end = handler.bounds_for_range(6..6).expect("last caret");
            end.origin.x - start.origin.x
        });
        let painted = app.shell(|_, window, _| {
            let mut font = ui::font(ui_tokens::FONT_SANS);
            font.fallbacks = Some(blocksuite_editor::default_font_fallbacks());
            let text = SharedString::from("ab中文cd");
            let run = TextRun {
                len: text.len(),
                font,
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_line(text, px(18.0), &[run], None)
                .width
        });
        assert!(
            (advance - painted).abs() <= px(0.001),
            "expected 18 px caret advance {painted:?}, got {advance:?}"
        );
        let middle = app.input(|handler| handler.bounds_for_range(3..3).expect("CJK caret"));
        app.window.simulate_click(middle.center());
        app.input(|handler| {
            assert_eq!(
                handler.selected_text_range(false).expect("selection").range,
                3..3
            );
            handler.replace_text_in_range(None, "X");
        });
        app.shell(|shell, _, _| assert_eq!(shell.state.quick_search.query, "ab中X文cd"));
    }

    #[test]
    fn quick_search_preedit_and_commit_leave_the_active_crdt_unchanged() {
        let app = TestShell::new(1100, 780);
        let before = app.active_document_update();
        app.click("desktop.sidebar.quick_search");
        app.input(|handler| handler.replace_and_mark_text_in_range(None, "中文", Some(1..1)));
        app.shell(|shell, _, _| {
            assert_eq!(shell.search_input.text(), "");
            assert_eq!(shell.state.quick_search.query, "中文");
        });
        assert_eq!(app.active_document_update(), before);
        app.input(|handler| handler.unmark_text());
        app.shell(|shell, _, _| assert_eq!(shell.search_input.text(), "中文"));
        assert_eq!(app.active_document_update(), before);
    }

    #[test]
    fn quick_search_copy_and_cut_only_change_the_clipboard_with_a_selection() {
        let app = TestShell::new(1100, 780);
        app.click("desktop.sidebar.quick_search");
        for modifier in ["ctrl", "cmd"] {
            app.input(|handler| handler.replace_text_in_range(None, "sea"));
            app.shell(|_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string("prior".into())));
            let (copy, cut) = if modifier == "ctrl" {
                ("ctrl-c", "ctrl-x")
            } else {
                ("cmd-c", "cmd-x")
            };
            app.key(copy);
            app.key(cut);
            app.shell(|shell, _, cx| {
                assert_eq!(shell.state.quick_search.query, "sea");
                assert_eq!(
                    cx.read_from_clipboard()
                        .and_then(|item| item.text())
                        .as_deref(),
                    Some("prior")
                );
            });
            app.key("ctrl-a");
            app.key(copy);
            app.shell(|shell, _, cx| {
                assert_eq!(shell.state.quick_search.query, "sea");
                assert_eq!(shell.search_input.shown_selection().0, 0..3);
                assert_eq!(
                    cx.read_from_clipboard()
                        .and_then(|item| item.text())
                        .as_deref(),
                    Some("sea")
                );
                cx.write_to_clipboard(ClipboardItem::new_string("prior".into()));
            });
            app.key(cut);
            app.shell(|shell, _, cx| {
                assert!(shell.state.quick_search.query.is_empty());
                assert_eq!(
                    cx.read_from_clipboard()
                        .and_then(|item| item.text())
                        .as_deref(),
                    Some("sea")
                );
            });
        }
    }

    #[test]
    fn quick_search_recent_uses_visits_and_opens_the_first_result() {
        use std::collections::HashSet;

        use affine_store::directory::DocMode;

        for click in [false, true] {
            let app = TestShell::new(1280, 800);
            let (id, updated_at) = app.shell(|shell, _, cx| {
                for i in 0..8 {
                    shell.state.store.create_doc(
                        format!("Search fixture {i}"),
                        DocMode::Page,
                        None,
                        1_764_310_000_000 + i,
                    );
                }
                let id = shell.state.store.search_docs("", 8)[7].doc_id.clone();
                let updated_at = shell
                    .state
                    .store
                    .get_doc(&id)
                    .expect("document")
                    .meta
                    .updated_at_ms;
                shell.state.open_doc_in_active_pane(&id);
                cx.notify();
                (id, updated_at)
            });
            app.frame();
            app.click("desktop.sidebar.quick_search");
            let row = format!("desktop.qs.doc.{id}");
            app.shell(|shell, window, _| {
                let state = &shell.state;
                let items = state
                    .quick_search
                    .items_with_split(&state.store, &state.split);
                assert!(matches!(
                    &items[0],
                    QuickSearchItem::Doc { doc_id, recent: true, .. } if doc_id == &id
                ));
                let mut docs = HashSet::new();
                let mut recent_count = 0;
                for item in items {
                    if let QuickSearchItem::Doc { doc_id, recent, .. } = item {
                        assert!(docs.insert(doc_id));
                        recent_count += usize::from(recent);
                    }
                }
                assert_eq!(docs.len(), 8);
                assert_eq!(recent_count, 2);
                let snapshot = window.frame_snapshot();
                assert_eq!(
                    snapshot.elements[row.as_str()].bounds.y,
                    snapshot.elements["desktop.qs.input"].bounds.y + 66.0 + 36.0
                );
            });
            app.key("escape");
            app.click("desktop.sidebar.all_docs");
            app.click("desktop.sidebar.quick_search");
            if click {
                app.click(&row);
            } else {
                app.key("enter");
            }
            app.shell(|shell, _, _| {
                assert_eq!(
                    shell.state.split.active().active_route().doc_id(),
                    Some(id.as_str())
                );
                assert_eq!(
                    shell
                        .state
                        .store
                        .get_doc(&id)
                        .expect("document")
                        .meta
                        .updated_at_ms,
                    updated_at
                );
                assert!(!shell.state.quick_search.open);
            });
        }
    }

    #[test]
    fn quick_search_document_click_and_enter_use_document_link_modifiers() {
        use crate::DocViewMode;
        use ui::{MouseButton, MouseMoveEvent, MouseUpEvent, PlatformInput};

        for (width, key, tabs, panes, peek) in [
            (1280, "enter", 1, 1, false),
            (1280, "shift-enter", 1, 1, true),
            (639, "shift-enter", 1, 1, true),
            (1280, "ctrl-enter", 2, 1, false),
            (1280, "cmd-enter", 2, 1, false),
            (640, "alt-enter", 1, 2, false),
            (639, "alt-enter", 1, 1, false),
        ] {
            for (web_chrome, click) in [(false, false), (false, true), (true, false), (true, true)]
            {
                let app = TestShell::new(width, 800);
                let original_tab_id = app.shell(|shell, window, cx| {
                    shell.state.web_chrome = web_chrome;
                    shell.open_search(window, cx);
                    let pane = &shell.state.split.panes[0];
                    assert_eq!(pane.tabs.len(), 1);
                    pane.active_tab().id
                });
                app.frame();
                app.input(|input| input.replace_text_in_range(None, "Release Spatial Board"));
                if click {
                    let modifiers = Keystroke::parse(key).unwrap().modifiers;
                    let position = app.shell(|_, window, _| {
                        let b = window.frame_snapshot().elements["desktop.qs.doc.doc-board"].bounds;
                        point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
                    });
                    app.window
                        .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                            position,
                            pressed_button: None,
                            modifiers,
                        }));
                    app.window
                        .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                            button: MouseButton::Left,
                            position,
                            modifiers,
                            click_count: 1,
                            first_mouse: false,
                        }));
                    app.window
                        .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                            button: MouseButton::Left,
                            position,
                            modifiers,
                            click_count: 1,
                        }));
                    app.frame();
                } else {
                    app.key(key);
                }
                app.shell(|shell, window, cx| {
                    let split = &shell.state.split;
                    let context = format!("{key}, click={click}, web_chrome={web_chrome}");
                    assert!(!shell.state.quick_search.open, "{context}");
                    let tab_pane = &split.panes[0];
                    // The native test host uses app tabs for Cmd/Ctrl in either chrome mode.
                    assert_eq!(tab_pane.tabs.len(), tabs, "{context}");
                    assert_eq!(tab_pane.tabs[0].id, original_tab_id, "{context}");
                    assert_eq!(
                        tab_pane.active_tab().id != original_tab_id,
                        tabs == 2,
                        "{context}"
                    );
                    assert_eq!(split.panes.len(), panes, "{context}");
                    assert_eq!(split.active_pane, panes - 1);
                    if peek {
                        assert_eq!(shell.state.peek_view.doc_id.as_deref(), Some("doc-board"));
                        assert_eq!(split.active().active_route().doc_id(), Some("doc-arch"));
                        assert!(shell.peek_focus.editor_scope.contains_focused(window, cx));
                        let editor = shell.editor_host().peek_entity().expect("Peek editor");
                        assert_eq!(editor.read(cx).mode(), playground::PlaygroundMode::Edgeless);
                    } else {
                        assert!(!shell.state.peek_view.is_open());
                        assert_eq!(split.active().active_route().doc_id(), Some("doc-board"));
                        assert_eq!(split.active().active_mode(), DocViewMode::Edgeless);
                        if tabs == 2 {
                            assert_eq!(split.panes[0].tabs[0].route.doc_id(), Some("doc-arch"));
                        }
                        if panes == 2 {
                            assert_eq!(split.panes[0].active_route().doc_id(), Some("doc-arch"));
                        }
                    }
                });
            }
        }
    }

    #[test]
    fn quick_search_group_rows_navigate_by_id_and_focus_the_destination_pane() {
        use crate::DesktopRoute;

        for (tag_mode, query, row, key, route) in [
            (
                true,
                "#diagrams",
                "desktop.qs.tag.architecture",
                Some("enter"),
                DesktopRoute::Tag("architecture".into()),
            ),
            (
                true,
                "#diagrams",
                "desktop.qs.tag.architecture",
                Some("shift-enter"),
                DesktopRoute::Tag("architecture".into()),
            ),
            (
                false,
                "Rust Native Core",
                "desktop.qs.collection.col-rust-core",
                Some("ctrl-enter"),
                DesktopRoute::Collection("col-rust-core".into()),
            ),
            (
                false,
                "Rust Native Core",
                "desktop.qs.collection.col-rust-core",
                Some("alt-enter"),
                DesktopRoute::Collection("col-rust-core".into()),
            ),
            (
                false,
                "Rust Native Core",
                "desktop.qs.collection.col-rust-core",
                None,
                DesktopRoute::Collection("col-rust-core".into()),
            ),
        ] {
            let app = TestShell::new(1280, 800);
            app.shell(|shell, window, cx| {
                assert!(shell.state.store.rename_tag("architecture", "Diagrams"));
                shell.open_search(window, cx);
                if tag_mode {
                    shell.enter_tag_filter_mode(window, cx);
                }
            });
            app.frame();
            app.input(|input| input.replace_text_in_range(None, query));
            if let Some(key) = key {
                app.key(key);
            } else {
                app.click(row);
            }
            app.shell(|shell, window, _| {
                assert!(!shell.state.quick_search.open);
                assert_eq!(shell.state.split.active().active_route(), &route);
                assert_eq!(shell.state.split.panes.len(), 1);
                assert_eq!(shell.state.split.active_pane, 0);
                assert!(shell.peek_focus.active_pane_focus.is_focused(window));
                let docs = match &route {
                    DesktopRoute::Tag(id) => shell.state.store.docs_for_tag(id),
                    DesktopRoute::Collection(id) => shell.state.store.docs_for_collection(id),
                    _ => unreachable!(),
                };
                assert!(docs.iter().any(|doc| doc.id == "doc-arch"));
                assert!(
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.pane.0")
                );
                assert!(!shell.quick_search_focus.is_focused(window));
            });
        }
    }

    #[test]
    fn quick_search_clips_a_partial_row_and_its_visible_area_opens_the_document() {
        let app = TestShell::new(1280, 800);
        app.click("desktop.sidebar.all_docs");
        app.click("desktop.sidebar.quick_search");
        app.shell(|shell, _, cx| {
            shell.state.quick_search.scroll_y = 37.0;
            cx.notify();
        });
        app.frame();
        let (id, click) = app.shell(|shell, window, _| {
            let state = &shell.state;
            let items = state
                .quick_search
                .items_with_split(&state.store, &state.split);
            let QuickSearchItem::Doc { doc_id, .. } = &items[0] else {
                panic!("first result must be a document");
            };
            let row =
                &window.frame_snapshot().elements[format!("desktop.qs.doc.{doc_id}").as_str()];
            assert_eq!(row.bounds.height, 44.0);
            assert_eq!(row.content_mask.y, row.bounds.y + 1.0);
            assert_eq!(row.bounds.y + row.bounds.height - row.content_mask.y, 43.0);
            (
                doc_id.clone(),
                point(px(row.bounds.x + 12.0), px(row.content_mask.y + 5.0)),
            )
        });
        app.window.simulate_click(click);
        app.frame();
        app.shell(|shell, _, _| {
            assert_eq!(
                shell.state.split.active().active_route().doc_id(),
                Some(id.as_str())
            );
            assert!(!shell.state.quick_search.open);
        });
    }

    #[test]
    fn quick_search_arrow_keys_reveal_each_result_in_a_short_desktop_window() {
        let app = TestShell::new(800, 300);
        app.click("desktop.sidebar.quick_search");
        let row_ids = app.shell(|shell, _, _| {
            let state = &shell.state;
            state
                .quick_search
                .items_with_split(&state.store, &state.split)
                .into_iter()
                .enumerate()
                .map(|(index, item)| match item {
                    QuickSearchItem::Doc { doc_id, .. } => format!("desktop.qs.doc.{doc_id}"),
                    QuickSearchItem::Command(_) => format!("desktop.qs.cmd.{index}"),
                    other => panic!("unexpected result for an empty query: {other:?}"),
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(row_ids.len(), 12);
        for (index, id) in row_ids
            .iter()
            .enumerate()
            .cycle()
            .skip(1)
            .take(row_ids.len())
        {
            app.key("down");
            app.shell(|shell, window, _| {
                assert_eq!(shell.state.quick_search.selected_index, index);
                let row = &window.frame_snapshot().elements[id.as_str()];
                assert!(row.bounds.y >= row.content_mask.y, "{id}");
                assert!(
                    row.bounds.y + row.bounds.height
                        <= row.content_mask.y + row.content_mask.height,
                    "{id}"
                );
            });
        }
    }

    #[test]
    fn quick_search_arrow_and_enter_create_a_page_with_the_query_title() {
        use crate::quick_search::QuickCommandId;

        let app = TestShell::new(1280, 800);
        app.click("desktop.sidebar.quick_search");
        app.input(|handler| handler.replace_text_in_range(None, "Quarterly Spec"));
        app.key("down");
        app.key("up");
        app.shell(|shell, _, _| {
            let state = &shell.state;
            let items = state
                .quick_search
                .items_with_split(&state.store, &state.split);
            assert_eq!(
                items[state.quick_search.selected_index],
                QuickSearchItem::Command(QuickCommandId::NewPage)
            );
        });
        app.key("enter");
        app.shell(|shell, _, _| {
            let state = &shell.state;
            let id = state
                .split
                .active()
                .active_route()
                .doc_id()
                .expect("active document");
            let entry = state.store.get_doc(id).expect("created document");
            assert_eq!(entry.meta.title, "Quarterly Spec");
            assert_eq!(
                entry.meta.default_mode,
                affine_store::directory::DocMode::Page
            );
            assert_eq!(
                entry
                    .session
                    .read_page_snapshot()
                    .expect("document snapshot")
                    .title(),
                "Quarterly Spec"
            );
            assert!(!state.quick_search.open);
        });
    }

    #[test]
    fn narrow_quick_search_preserves_the_drawer_on_cancel_and_closes_it_on_navigation() {
        for confirm in ["enter", "click"] {
            let app = TestShell::new(390, 844);
            app.click("desktop.topbar.sidebar_toggle");

            for cancel in ["escape", "unfocused escape", "backdrop"] {
                app.click("desktop.sidebar.quick_search");
                if cancel == "unfocused escape" {
                    app.shell(|shell, window, cx| {
                        window.focus(&shell.focus_handle, cx);
                        assert!(!shell.quick_search_focus.is_focused(window));
                    });
                    app.frame();
                }
                if cancel.ends_with("escape") {
                    app.key("escape");
                } else {
                    app.window.simulate_click(point(px(8.0), px(80.0)));
                    app.frame();
                }
                app.shell(|shell, _, _| {
                    assert!(!shell.state.quick_search.open);
                    assert!(shell.state.sidebar.open);
                });
            }

            app.click("desktop.sidebar.quick_search");
            app.input(|handler| handler.replace_text_in_range(None, "syn"));
            if confirm == "enter" {
                app.key("enter");
            } else {
                app.click("desktop.qs.doc.doc-sync");
            }
            app.shell(|shell, window, _| {
                assert_eq!(
                    shell.state.split.active().active_route().doc_id(),
                    Some("doc-sync")
                );
                assert!(!shell.state.quick_search.open);
                assert!(!shell.state.sidebar.open);
                assert!(
                    !window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.sidebar.backdrop")
                );
            });
        }
    }

    #[test]
    fn quick_search_literal_hash_and_tag_filter_submode_round_trip() {
        use crate::{DesktopRoute, quick_search::QuickCommandId};
        use affine_store::directory::DocMode;

        let app = TestShell::new(1280, 800);
        let (issue_id, issue_summary) = app.shell(|shell, _, _| {
            assert!(shell.state.store.rename_tag("architecture", "Diagrams"));
            let id =
                shell
                    .state
                    .store
                    .create_doc("Issue #123", DocMode::Page, None, 1_764_320_000_000);
            let summary = shell
                .state
                .store
                .get_doc(&id)
                .expect("issue doc")
                .meta
                .summary
                .clone();
            (id, summary)
        });
        app.click("desktop.sidebar.quick_search");

        // Typing `#123` in main mode searches literally without tag hijacking.
        app.input(|input| input.replace_text_in_range(None, "#123"));
        app.shell(|shell, window, _| {
            let items = shell.state.quick_search.items(&shell.state.store);
            assert!(!shell.state.quick_search.tag_filter_mode);
            assert_eq!(
                items.first(),
                Some(&QuickSearchItem::Doc {
                    doc_id: issue_id.clone(),
                    title: "Issue #123".into(),
                    summary: issue_summary.clone(),
                    is_edgeless: false,
                    is_journal: false,
                    recent: false,
                })
            );
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.qs.tag_pill")
            );
        });
        app.key("enter");
        app.shell(|shell, _, _| {
            assert!(!shell.state.quick_search.open);
            assert_eq!(
                shell.state.split.active().active_route(),
                &DesktopRoute::Doc(issue_id.clone())
            );
        });

        // Activate `Filter docs by tag` via Enter and click, then exit via Backspace / Escape / pill.
        for exit_method in ["backspace", "escape-empty", "escape-query", "pill"] {
            app.click("desktop.sidebar.quick_search");
            app.input(|input| input.replace_text_in_range(None, "filter docs"));
            let cmd_row = app.shell(|shell, _, _| {
                let items = shell
                    .state
                    .quick_search
                    .items_with_split(&shell.state.store, &shell.state.split);
                let index = items
                    .iter()
                    .position(|item| {
                        *item == QuickSearchItem::Command(QuickCommandId::FilterDocsByTag)
                    })
                    .expect("FilterDocsByTag command");
                format!("desktop.qs.cmd.{index}")
            });
            if exit_method == "pill" {
                app.click(&cmd_row);
            } else {
                app.key("enter");
            }
            app.shell(|shell, window, _| {
                assert!(shell.state.quick_search.open);
                assert!(shell.state.quick_search.tag_filter_mode);
                assert!(shell.state.quick_search.query.is_empty());
                assert!(shell.search_input.display_text().is_empty());
                assert!(shell.quick_search_focus.is_focused(window));
                assert!(
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.qs.tag_pill")
                );
            });

            // Non-empty Backspace only edits the query and stays in tag filter mode.
            app.input(|input| input.replace_text_in_range(None, "diag"));
            app.key("backspace");
            app.shell(|shell, _, _| {
                assert!(shell.state.quick_search.tag_filter_mode);
                assert_eq!(shell.state.quick_search.query, "dia");
            });

            match exit_method {
                "backspace" => {
                    app.input(|input| input.replace_text_in_range(Some(0..3), ""));
                    app.key("backspace");
                }
                "escape-empty" => {
                    app.input(|input| input.replace_text_in_range(Some(0..3), ""));
                    app.key("escape");
                }
                "escape-query" => {
                    app.key("escape");
                }
                "pill" => {
                    app.click("desktop.qs.tag_pill");
                }
                _ => unreachable!(),
            }
            app.shell(|shell, window, _| {
                assert!(shell.state.quick_search.open);
                assert!(!shell.state.quick_search.tag_filter_mode);
                assert!(shell.state.quick_search.query.is_empty());
                assert!(shell.search_input.display_text().is_empty());
                assert!(shell.quick_search_focus.is_focused(window));
                assert!(
                    !window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.qs.tag_pill")
                );
            });
            app.key("escape");
            app.shell(|shell, _, _| assert!(!shell.state.quick_search.open));
        }

        // Backdrop click closes the entire modal even while in tag filter mode.
        app.click("desktop.sidebar.quick_search");
        app.shell(|shell, window, cx| shell.enter_tag_filter_mode(window, cx));
        app.frame();
        app.window.simulate_click(point(px(8.0), px(80.0)));
        app.frame();
        app.shell(|shell, _, _| {
            assert!(!shell.state.quick_search.open);
            assert!(!shell.state.quick_search.tag_filter_mode);
        });
    }
}
