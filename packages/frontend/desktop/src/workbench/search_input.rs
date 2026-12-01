use std::{collections::HashMap, time::Duration};

use blocksuite_editor::inline_input::{Utf16ImeBuffer, sanitize_input};
use ui::{
    App, Bounds, Context, Entity, EntityId, FocusHandle, FontWeight, Global, InteractiveElement,
    IntoElement, KeyDownEvent, Modifiers, MouseDownEvent, ParentElement, Pixels, RenderOnce,
    Styled, Task, Window, div, px,
};

use crate::{
    DesktopPalette, DesktopRoute, palette_for,
    quick_search::{QUICK_SEARCH_HEIGHT, QuickSearchItem},
    theme_shadow,
    views_extra::Destination,
    widgets::{
        ClickPreedit, input_canvas, single_line_ime,
        single_line_input::{EditKeyOutcome, LineStyle, SingleLineCore, SingleLineHost},
    },
};

use super::{DesktopShellView, SPLIT_BREAKPOINT, interaction::modal_size};

impl DesktopShellView {
    /// Show a centered single-line toast for Quick Search commands until the shared line toast lands.
    pub(crate) fn show_toast(&self, message: &'static str, cx: &mut Context<Self>) {
        show_shell_toast(message, cx);
    }

    /// Open Quick Search with the keyboard focus in its search field.
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let account_settings_available = self.cloud.active_scope.as_ref().is_some_and(|scope| {
            use affine_client::auth::AccountAccess;
            match self.cloud.access(scope) {
                AccountAccess::Active => self
                    .cloud
                    .accounts
                    .get(scope)
                    .is_some_and(|account| account.profile.is_some()),
                AccountAccess::VaultLocked => true,
                _ => false,
            }
        });
        self.state.open_quick_search();
        self.state.quick_search.account_settings_available = account_settings_available;
        self.state.quick_search.workspace_readonly = self.is_workspace_readonly();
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

    pub(crate) fn show_explorer_overview(&mut self, destination: Destination) {
        let pane = self.state.split.active();
        self.state.quick_search.explorer_overview_request.set(Some((
            pane.id,
            pane.active_tab().id,
            destination,
        )));
    }

    pub(crate) fn finish_search(
        &mut self,
        close_drawer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
            self.search_input = SingleLineCore::new(qs.query.clone());
        }
    }

    pub(crate) fn click_search_input(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search_input.bounds = self.state.quick_search.text_bounds;
        let style = self.line_style();
        if self.search_input.click(
            event,
            &self.quick_search_focus,
            style,
            ClickPreedit::Commit,
            window,
            cx,
        ) {
            self.search_input_changed(window, cx);
        }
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
        let changed = !self.search_input.text().is_empty() || self.search_input.composing();
        self.search_input = SingleLineCore::default();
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
        if self.search_input.composing() {
            if self
                .search_input
                .handle_edit_key(&event.keystroke, window, cx)
                == EditKeyOutcome::Handled
            {
                self.search_input_changed(window, cx);
                return true;
            }
            let refocus = !self.quick_search_focus.is_focused(window);
            if refocus {
                window.focus(&self.quick_search_focus, cx);
            }
            return refocus;
        }
        if key == "tab" {
            return false;
        }
        // `Cmd/Ctrl+K` toggles the palette, as `CMDKQuickSearchService.toggle` does.
        if key == "k"
            && super::interaction::is_primary_cmd(modifiers, cx.platform_info().is_mac())
            && !modifiers.alt
            && !modifiers.shift
        {
            self.dismiss_modal(window, cx);
            return true;
        }
        if key == "escape" {
            if self.state.quick_search.tag_filter_mode {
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
                let items = self.state.quick_search_items();
                let qs = &mut self.state.quick_search;
                qs.move_selection(if key == "up" { -1 } else { 1 }, items.len());
                let vw = window.viewport_size().width.into();
                let vh = window.viewport_size().height.into();
                qs.reveal_selection(&items, vw, vh, modal_size(vw, vh, QUICK_SEARCH_HEIGHT).1);
                cx.notify();
            }
            "enter" => {
                let items = self.state.quick_search_items();
                let index = self
                    .state
                    .quick_search
                    .selected_index
                    .min(items.len().saturating_sub(1));
                if let Some(item) = items.into_iter().nth(index) {
                    self.submit_search_item(item, modifiers, window, cx);
                }
            }
            _ => match self
                .search_input
                .handle_edit_key(&event.keystroke, window, cx)
            {
                EditKeyOutcome::Handled | EditKeyOutcome::Edited => {
                    self.search_input_changed(window, cx)
                }
                EditKeyOutcome::Unhandled if key == "v" && command => return refocus,
                EditKeyOutcome::Unhandled
                    if refocus && !command && event.keystroke.key_char.is_some() =>
                {
                    if let Some(text) = &event.keystroke.key_char {
                        // The previous editor owns the input handler until the next draw.
                        self.search_input.buffer.replace(None, text);
                        self.search_input_changed(window, cx);
                    }
                }
                _ => return event.keystroke.key_char.is_none() || command,
            },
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
            QuickSearchItem::Command(command) => self.run_search_command(command, window, cx),
            QuickSearchItem::Create(mode) => self.submit_search_create(mode, window, cx),
            QuickSearchItem::ShellCommand(command) => {
                self.run_shell_search_command(command, window, cx)
            }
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
    _: &Utf16ImeBuffer,
    focus: FocusHandle,
    palette: DesktopPalette,
    entity: Entity<DesktopShellView>,
) -> impl IntoElement + use<> {
    let style = LineStyle {
        text: palette.text_primary,
        ..search_line_style()
    };
    input_canvas(entity, focus, style, palette.into(), true, true)
        .absolute()
        .inset_0()
}

fn search_line_style() -> LineStyle {
    LineStyle::new(px(ui_tokens::TYPOGRAPHY.font_h6_px))
}

impl SingleLineHost for DesktopShellView {
    fn input(&self) -> &SingleLineCore {
        &self.search_input
    }
    fn input_mut(&mut self) -> &mut SingleLineCore {
        &mut self.search_input
    }
    fn line_style(&self) -> LineStyle {
        search_line_style()
    }
    fn set_input_bounds(&mut self, bounds: Bounds<Pixels>) {
        self.state.quick_search.text_bounds = Some(bounds);
        self.search_input.bounds = Some(bounds);
    }
    fn ime_active(&self) -> bool {
        self.state.quick_search.open
    }
    fn ime_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut SingleLineCore),
    ) {
        if self.ime_active() {
            edit(&mut self.search_input);
            self.search_input_changed(window, cx);
        }
    }
}
single_line_ime!(DesktopShellView);

// Temporary single-line toast state for Quick Search commands; remove once the shared line toast lands.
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
    use ui::{ClipboardItem, Hsla, SharedString, TextRun, point, size};

    use ui::{
        AnyWindowHandle, AppContext, Application, ApplicationHandle, HeadlessPlatform,
        HeadlessWindow, Keystroke, PlatformInputHandler, PlatformWindow, WindowBounds,
        WindowHandle, WindowOptions,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, quick_search::ShellCommand, register_desktop_fonts};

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
                // An empty query lists the recent documents and no other document.
                assert_eq!(docs.len(), recent_count);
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
    fn enter_from_quick_search_opens_navigation_targets_and_dialogs() {
        use affine_client::auth::AccountAccess;
        use affine_client::remote::AccountProfile;
        use affine_store::{AccountScope, CanonicalOrigin};

        let app = TestShell::new(1280, 800);
        app.shell(|shell, _, _| {
            let scope = AccountScope {
                origin: CanonicalOrigin::parse("https://example.com").unwrap(),
                user_id: "lin".into(),
            };
            shell.cloud.active_scope = Some(scope.clone());
            shell
                .cloud
                .access
                .insert(scope.clone(), AccountAccess::Active);
            shell.cloud.accounts.entry(scope).or_default().profile = Some(AccountProfile {
                id: "lin".into(),
                name: Some("Lin".into()),
                email: Some("lin@example.com".into()),
                avatar_url: None,
            });
        });

        for (command, query, target) in [
            (
                ShellCommand::Collections,
                "Go to Collection List",
                "desktop.explorer.overview.more.col-rust-core",
            ),
            (
                ShellCommand::Tags,
                "Go to Tag List",
                "desktop.explorer.overview.more.architecture",
            ),
            (
                ShellCommand::AllDocs,
                "Go to all docs",
                "desktop.explorer.display",
            ),
            (ShellCommand::Trash, "Go to trash", "desktop.trash.view"),
            (
                ShellCommand::Workspaces,
                "Go to workspace",
                "desktop.sidebar.workspace_menu",
            ),
            (
                ShellCommand::Settings,
                "Go to Settings",
                "desktop.settings.appearance.language",
            ),
            (
                ShellCommand::AccountSettings,
                "Account Settings",
                "desktop.settings.account.title",
            ),
        ] {
            app.key(if cfg!(target_os = "macos") {
                "cmd-k"
            } else {
                "ctrl-k"
            });
            app.input(|input| input.replace_text_in_range(None, query));
            app.shell(|shell, _, _| {
                let state = &mut shell.state;
                let items = state.quick_search_items();
                state.quick_search.selected_index = items
                    .iter()
                    .position(|item| *item == QuickSearchItem::ShellCommand(command))
                    .unwrap_or_else(|| panic!("missing search command {command:?}"));
            });
            app.key("enter");
            app.shell(|shell, window, _| {
                let frame = window.frame_snapshot();
                assert!(!shell.state.quick_search.open, "{command:?}");
                assert!(
                    frame.elements.contains_key(target),
                    "{command:?}: {target}; route={:?}; pending={:?}; visible={:?}",
                    shell.state.split.active().active_route(),
                    shell.state.quick_search.explorer_overview_request.get(),
                    frame
                        .elements
                        .keys()
                        .filter(|id| ui::harness::local_id_of(id).starts_with("desktop.explorer"))
                        .collect::<Vec<_>>(),
                );
                match command {
                    ShellCommand::AllDocs => {
                        assert_eq!(
                            shell.state.split.active().active_route(),
                            &DesktopRoute::AllDocs
                        );
                    }
                    ShellCommand::Trash => {
                        assert_eq!(
                            shell.state.split.active().active_route(),
                            &DesktopRoute::Trash
                        );
                    }
                    _ => {}
                }
            });
            app.key("escape");
        }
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
                    QuickSearchItem::Command(_) | QuickSearchItem::ShellCommand(_) => {
                        format!("desktop.qs.cmd.{index}")
                    }
                    other => panic!("unexpected result for an empty query: {other:?}"),
                })
                .collect::<Vec<_>>()
        });
        // No recent document yet: the 56 commands of the showcase with no open document.
        assert_eq!(row_ids.len(), 56);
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
        use affine_store::directory::DocMode;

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
                QuickSearchItem::Create(DocMode::Page)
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

    #[test]
    fn primary_k_closes_the_open_palette_and_ignores_shift_and_alt() {
        let app = TestShell::new(1280, 800);
        let primary = app.shell(|_, _, cx| {
            if cx.platform_info().is_mac() {
                "cmd"
            } else {
                "ctrl"
            }
        });
        let open = |app: &TestShell| app.shell(|shell, _, _| shell.state.quick_search.open);
        for (key, after) in [
            ("k", true),
            ("shift-k", true),
            ("alt-k", true),
            ("k", false),
            ("k", true),
        ] {
            let keystroke: &'static str = format!("{primary}-{key}").leak();
            app.key(keystroke);
            assert_eq!(open(&app), after, "{keystroke}");
        }
    }

    #[test]
    fn palette_commands_run_their_settings_shell_and_document_actions() {
        use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
        use playground::EditorFontStyle;

        use crate::{
            DesktopModal, Locale,
            doc_store::PageWidth,
            quick_search::{DocCommand, QuickCommandId},
            split_view::DocViewMode,
        };

        let app = TestShell::new(1280, 800);
        let run = |command: QuickCommandId| {
            app.shell(|shell, window, cx| {
                shell.open_search(window, cx);
                shell.run_search_command(command, window, cx);
                assert!(
                    !shell.state.quick_search.open,
                    "{command:?} closes the palette"
                );
            });
            app.frame();
        };
        let toast = |app: &TestShell| {
            app.shell(|_, _, cx| {
                cx.has_global::<ShellToasts>()
                    .then(|| cx.global::<ShellToasts>().0.get(&cx.entity_id()))
                    .flatten()
                    .map(|toast| toast.message)
            })
        };

        // Settings commands.
        run(QuickCommandId::FontStyle(EditorFontStyle::Serif));
        run(QuickCommandId::DefaultPageWidth(PageWidth::Full));
        run(QuickCommandId::DisplayLanguage(Locale::Fr));
        app.shell(|shell, _, _| {
            assert_eq!(shell.state.editor_font.style, EditorFontStyle::Serif);
            assert!(shell.state.full_width_layout());
            assert_eq!(shell.state.locale(), Locale::Fr);
        });
        run(QuickCommandId::DisplayLanguage(Locale::En));
        run(QuickCommandId::DefaultPageWidth(PageWidth::Standard));

        // Shell commands.
        run(QuickCommandId::ContactUs);
        app.shell(|shell, window, cx| {
            assert_eq!(shell.state.modal, Some(DesktopModal::Settings));
            shell.dismiss_modal(window, cx);
        });

        // Document commands on the page in the active pane.
        let doc = "doc-arch";
        let doc_count = app.shell(|shell, _, cx| {
            shell.state.open_doc_in_active_pane(doc);
            cx.notify();
            shell.state.store.visible_docs().len()
        });
        app.frame();
        let mode =
            |app: &TestShell| app.shell(|shell, _, _| shell.state.split.active().active_mode());
        run(QuickCommandId::Doc(
            DocCommand::SwitchMode,
            DocViewMode::Page,
        ));
        assert_eq!(mode(&app), DocViewMode::Edgeless);
        run(QuickCommandId::Doc(
            DocCommand::Convert,
            DocViewMode::Edgeless,
        ));
        assert_eq!(mode(&app), DocViewMode::Page);
        assert_eq!(toast(&app), Some("Page Mode"));

        let favorite = |app: &TestShell| {
            app.shell(|shell, _, _| {
                shell
                    .state
                    .store
                    .is_favorite(&FavoriteRef::new(FavoriteKind::Doc, doc))
            })
        };
        let before = favorite(&app);
        run(QuickCommandId::Doc(
            DocCommand::Favorite(!before),
            DocViewMode::Page,
        ));
        assert_eq!(favorite(&app), !before);
        let expected = if before {
            "Remove from favourites"
        } else {
            "Add to favourites"
        };
        assert_eq!(toast(&app), Some(expected));

        run(QuickCommandId::SetPageWidth(PageWidth::Full));
        app.shell(|shell, _, _| assert!(shell.state.effective_page_full_width(doc)));

        for (command, overlay) in [
            (DocCommand::ViewInfo, true),
            (DocCommand::MoveToTrash, true),
        ] {
            run(QuickCommandId::Doc(command, DocViewMode::Page));
            app.shell(|shell, window, cx| {
                assert_eq!(shell.header_overlay.is_some(), overlay, "{command:?}");
                assert!(!shell.state.store.get_doc(doc).unwrap().meta.trashed);
                shell.close_header_overlay(window, cx);
            });
        }

        run(QuickCommandId::Doc(
            DocCommand::Duplicate,
            DocViewMode::Page,
        ));
        app.shell(|shell, _, _| {
            let active = shell.state.split.active().active_route().doc_id();
            assert!(active.is_some_and(|id| id != doc), "the copy opens");
            assert_eq!(shell.state.store.visible_docs().len(), doc_count + 1);
        });

        // A trashed document is restored; the mode switch leaves it alone.
        app.shell(|shell, _, cx| {
            assert!(shell.state.trash_doc(doc));
            shell
                .state
                .navigate_active_pane(DesktopRoute::Doc(doc.into()));
            cx.notify();
        });
        run(QuickCommandId::Doc(
            DocCommand::SwitchMode,
            DocViewMode::Page,
        ));
        assert_eq!(mode(&app), DocViewMode::Page);
        run(QuickCommandId::Doc(
            DocCommand::RestoreFromTrash,
            DocViewMode::Page,
        ));
        app.shell(|shell, _, _| {
            assert!(!shell.state.store.get_doc(doc).unwrap().meta.trashed);
        });

        // A read-only workspace refuses the commands that write it.
        app.shell(|shell, _, cx| {
            let id = shell.state.store.active_workspace().id.clone();
            shell.state.store.set_workspace_frozen(Some(id));
            let first = shell.state.store.visible_docs()[0].id.clone();
            shell.state.open_doc_in_active_pane(&first);
            cx.notify();
        });
        let (count, active, favorite_before) = app.shell(|shell, _, _| {
            let active = shell
                .state
                .split
                .active()
                .active_route()
                .doc_id()
                .map(str::to_owned)
                .expect("active document");
            let favorite = shell.state.store.get_doc(&active).unwrap().meta.is_favorite;
            (shell.state.store.visible_docs().len(), active, favorite)
        });
        for command in [
            QuickCommandId::NewPage,
            QuickCommandId::NewEdgeless,
            QuickCommandId::Doc(DocCommand::Duplicate, DocViewMode::Page),
            QuickCommandId::Doc(DocCommand::Favorite(!favorite_before), DocViewMode::Page),
        ] {
            run(command);
        }
        app.shell(|shell, _, _| {
            assert_eq!(shell.state.store.visible_docs().len(), count);
            assert_eq!(
                shell.state.split.active().active_route().doc_id(),
                Some(active.as_str())
            );
            assert_eq!(
                shell.state.store.get_doc(&active).unwrap().meta.is_favorite,
                favorite_before
            );
            let items = shell
                .state
                .quick_search
                .items_with_split(&shell.state.store, &shell.state.split);
            assert!(!items.iter().any(|item| matches!(
                item,
                QuickSearchItem::Command(QuickCommandId::NewPage | QuickCommandId::NewEdgeless)
            )));
            assert!(items.contains(&QuickSearchItem::Command(QuickCommandId::NewWorkspace)));
            shell.state.store.set_workspace_frozen(None);
        });

        // `New workspace` asks for the name, and the named workspace becomes the active one.
        let workspaces = app.shell(|shell, _, _| shell.state.store.workspaces.len());
        run(QuickCommandId::NewWorkspace);
        app.shell(|shell, _, _| {
            assert_eq!(
                shell.state.modal,
                Some(crate::DesktopModal::CreateWorkspace)
            );
            assert_eq!(shell.state.store.workspaces.len(), workspaces);
        });
        app.input(|input| input.replace_text_in_range(None, "Research"));
        app.frame();
        app.click("desktop.create_workspace_modal.create");
        app.shell(|shell, _, _| {
            assert_eq!(shell.state.modal, None);
            assert_eq!(shell.state.store.workspaces.len(), workspaces + 1);
            assert_eq!(shell.state.store.active_workspace_idx, workspaces);
            assert_eq!(shell.state.store.active_workspace().name, "Research");
        });
    }
}
