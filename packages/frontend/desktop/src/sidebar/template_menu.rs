use std::{cell::RefCell, rc::Rc};

use affine_store::directory::DocMode;
use ui::{
    AnyElement, App, Context, Div, ElementId, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, SharedString, SnapshotId, Stateful, StatefulInteractiveElement,
    Styled, ViewElement, Window, div, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{DesktopDocMeta, DesktopDocStore, ExplorerIconData},
    motion::anchored_overlay::TriggerBounds,
    widgets::menu_item::{
        MENU_ICON_SIZE, MENU_PADDING, MenuRowKind, menu_label, menu_row_box, menu_surface,
    },
    workbench::{
        DesktopShellView,
        page_header::doc_icon::{DocFallbackIcon, doc_icon_or_palette},
    },
};

#[derive(Clone, Debug)]
pub(crate) struct TemplatePopup {
    pub(crate) focus: FocusHandle,
    pub(crate) bounds: TriggerBounds,
}

pub(crate) fn template_doc_icon(
    store: &DesktopDocStore,
    doc: &DesktopDocMeta,
    today: &str,
    palette: DesktopPalette,
) -> AnyElement {
    let fallback = DocFallbackIcon::from_doc(doc, today).icon_svg();
    template_icon(store.doc_icon(&doc.id).as_ref(), fallback, palette)
}

/// The icon of a template at the size and the color of a menu row icon.
pub(crate) fn template_icon(
    custom: Option<&ExplorerIconData>,
    fallback: &'static [u8],
    palette: DesktopPalette,
) -> AnyElement {
    let palette = DesktopPalette {
        text_secondary: palette.icon_primary,
        ..palette
    };
    doc_icon_or_palette(custom, fallback, MENU_ICON_SIZE, MENU_ICON_SIZE, palette)
}

pub(crate) const HOW_TO_USE_TEMPLATE_URL: &str = "https://affine.pro/blog/how-to-use-template";

#[derive(Clone, Default)]
pub(crate) struct TemplateEmptyLinkFocus(Rc<RefCell<Option<FocusHandle>>>);

impl TemplateEmptyLinkFocus {
    fn set(&self, focus: FocusHandle) {
        *self.0.borrow_mut() = Some(focus);
    }

    pub(crate) fn get(&self) -> Option<FocusHandle> {
        self.0.borrow().clone()
    }
}

pub(crate) fn trap_template_empty_tab(
    panel: Stateful<Div>,
    panel_focus: FocusHandle,
    link_focus: TemplateEmptyLinkFocus,
) -> Stateful<Div> {
    panel.on_key_down(move |event, window, app| {
        let key = &event.keystroke;
        if key.key == "tab" && key.modifiers.number_of_modifiers() == u8::from(key.modifiers.shift)
        {
            if let Some(link) = link_focus.get() {
                let target = if link.is_focused(window) {
                    &panel_focus
                } else {
                    &link
                };
                window.focus(target, app);
            }
            window.prevent_default();
            app.stop_propagation();
        }
    })
}

/// The scrolling surface of a template menu.
pub(crate) fn template_menu_surface(
    id: impl Into<ElementId>,
    theme: ThemeMode,
    palette: DesktopPalette,
) -> Stateful<Div> {
    let mut menu = menu_surface(id, theme, palette).w(px(280.0));
    // The list of `0.27.5` is at most 360 px high inside the padding.
    menu.style().max_size.height = Some(px(360.0 + 2.0 * MENU_PADDING).into());
    menu.style().overflow.y = Some(ui::Overflow::Scroll);
    menu
}

struct TemplateEmptyRow {
    id: ElementId,
    snapshot: SnapshotId,
    link_id: ElementId,
    link_snapshot: SnapshotId,
    parent_snapshot: Option<SnapshotId>,
    label: SharedString,
    theme: ThemeMode,
    palette: DesktopPalette,
    link_focus: TemplateEmptyLinkFocus,
    on_open_url: Rc<dyn Fn(&mut Window, &mut App)>,
}

impl RenderOnce for TemplateEmptyRow {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let tokens = crate::theme_tokens_for(self.theme);
        let icon_primary = crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.icon);
        let focus_key = ElementId::NamedInteger(
            SharedString::new_static("desktop.template_empty.link.focus"),
            ui::hash(&self.link_id),
        );
        let focus = window
            .use_keyed_state(focus_key, app, |_, cx| {
                cx.focus_handle().tab_stop(true).tab_index(0)
            })
            .read(app)
            .clone();
        self.link_focus.set(focus.clone());
        let on_click = Rc::clone(&self.on_open_url);
        let on_key = self.on_open_url;
        let palette = self.palette;
        div()
            .id(self.id)
            .snapshot(self.snapshot.clone(), self.parent_snapshot)
            .snapshot_text(self.label.clone())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .p(px(4.0))
            .flex_shrink(0.0)
            .line_height(px(20.0))
            .child(
                svg()
                    .data(icons::INFORMATION.svg.as_bytes())
                    .size(px(20.0))
                    .flex_shrink(0.0)
                    .text_color(icon_primary),
            )
            .child(
                div()
                    .min_w_0()
                    .text_size(px(14.0))
                    .line_height(px(20.0))
                    .text_color(palette.text_secondary)
                    .child(self.label),
            )
            .child(div().flex_1().w(px(0.0)))
            .child(
                div()
                    .id(self.link_id)
                    .snapshot(self.link_snapshot, Some(self.snapshot))
                    .size(px(24.0))
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .track_focus(&focus)
                    .tab_stop(true)
                    .hover(move |s| s.bg(palette.hover_overlay))
                    .focus_visible(move |s| {
                        s.bg(palette.hover_overlay)
                            .border_1()
                            .border_color(palette.accent)
                    })
                    .on_click(move |_, window, app| on_click(window, app))
                    .on_key_down(move |event, window, app| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space")
                            && !event.keystroke.modifiers.modified()
                            && !event.is_held
                        {
                            window.prevent_default();
                            app.stop_propagation();
                            on_key(window, app);
                        }
                    })
                    .child(
                        svg()
                            .data(icons::DUAL_LINK.svg.as_bytes())
                            .size(px(20.0))
                            .text_color(icon_primary),
                    ),
            )
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn template_empty_row(
    id: ElementId,
    snapshot: SnapshotId,
    link_id: ElementId,
    link_snapshot: SnapshotId,
    parent_snapshot: Option<SnapshotId>,
    label: SharedString,
    (theme, palette): (ThemeMode, DesktopPalette),
    link_focus: TemplateEmptyLinkFocus,
    on_open_url: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    ViewElement::new(TemplateEmptyRow {
        id,
        snapshot,
        link_id,
        link_snapshot,
        parent_snapshot,
        label,
        theme,
        palette,
        link_focus,
        on_open_url: Rc::new(on_open_url),
    })
}

pub(crate) fn template_row(
    id: ElementId,
    snapshot: SnapshotId,
    title: SharedString,
    palette: DesktopPalette,
    icon: Option<AnyElement>,
) -> Stateful<Div> {
    let kind = MenuRowKind::Normal;
    menu_row_box(id, kind, palette)
        .snapshot(snapshot, None)
        .snapshot_text(title.clone())
        .child(icon.unwrap_or_else(|| {
            kind.icon(icons::TEMPLATE.svg.as_bytes(), palette)
                .into_any_element()
        }))
        .child(menu_label(title))
}

pub(crate) fn create_template(shell: &mut DesktopShellView, cx: &mut Context<DesktopShellView>) {
    if shell.is_workspace_readonly() {
        return;
    }
    shell.sync_editors(cx);
    let Ok(client) = blocksuite_playground_doc::try_random_client_id() else {
        return;
    };
    let now = shell.state.next_timestamp_ms();
    let id = shell.state.store.create_linked_doc(
        String::new(),
        DocMode::Page,
        now,
        &format!("template-{client:x}"),
    );
    if !id.is_empty() && shell.state.store.set_doc_is_template(&id, true) {
        shell.state.open_doc_in_active_pane(&id);
    } else if !id.is_empty() {
        shell.state.trash_doc(&id);
    }
    shell.flush_persistence();
    cx.notify();
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use anyhow::{Context as _, Result};
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, KeyDownEvent, Keystroke, Modifiers,
        MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, Render, WindowBounds,
        WindowOptions, point, size,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::palette_for;

    struct EmptyRowFixture {
        clicks: Rc<Cell<usize>>,
        panel_focus: FocusHandle,
        bg_focus: FocusHandle,
    }

    impl Render for EmptyRowFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.clicks.clone();
            let link_focus = TemplateEmptyLinkFocus::default();
            let panel = trap_template_empty_tab(
                div()
                    .id("test-template-panel")
                    .track_focus(&self.panel_focus)
                    .child(template_empty_row(
                        "test-template-empty".into(),
                        ui::snap_id!("desktop.sidebar.template.empty"),
                        "test-template-empty-link".into(),
                        ui::snap_id!("desktop.sidebar.template.empty.link"),
                        None,
                        "No template".into(),
                        (ThemeMode::Light, palette_for(ThemeMode::Light)),
                        link_focus.clone(),
                        move |_, _| clicks.set(clicks.get() + 1),
                    )),
                self.panel_focus.clone(),
                link_focus,
            );
            div().size_full().p(px(12.0)).child(panel).child(
                div()
                    .id("test-background-stop")
                    .track_focus(&self.bg_focus)
                    .tab_stop(true)
                    .size(px(16.0)),
            )
        }
    }

    #[test]
    fn template_empty_row_triggers_link_callback_only_on_external_link_button() -> Result<()> {
        let platform = HeadlessPlatform::new(320, 120, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            playground::register_bundled_fonts(cx).expect("register bundled fonts");
        });
        let clicks = Rc::new(Cell::new(0));
        let _window = app.update(|cx| {
            let clicks = clicks.clone();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(320.0), px(120.0)),
                    ))),
                    ..WindowOptions::default()
                },
                move |_, cx| {
                    let panel_focus = cx.focus_handle();
                    let bg_focus = cx.focus_handle().tab_stop(true).tab_index(0);
                    cx.new(|_| EmptyRowFixture {
                        clicks,
                        panel_focus,
                        bg_focus,
                    })
                },
            )
        })?;
        let headless = platform
            .windows()
            .first()
            .context("empty row fixture")?
            .clone();
        headless.request_frame();

        for (idx, pos) in [point(px(80.0), px(28.0)), point(px(292.0), px(28.0))]
            .into_iter()
            .enumerate()
        {
            headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
            headless.request_frame();
            headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
            headless.request_frame();
            assert_eq!(clicks.get(), idx);
        }
        Ok(())
    }

    #[test]
    fn template_empty_row_focuses_link_with_tab_and_activates_with_enter_or_space() -> Result<()> {
        let platform = HeadlessPlatform::new(320, 120, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            playground::register_bundled_fonts(cx).expect("register bundled fonts");
        });
        let clicks = Rc::new(Cell::new(0));
        let window = app.update(|cx| {
            let clicks = clicks.clone();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(320.0), px(120.0)),
                    ))),
                    ..WindowOptions::default()
                },
                move |window, cx| {
                    let panel_focus = cx.focus_handle();
                    let bg_focus = cx.focus_handle().tab_stop(true).tab_index(0);
                    window.focus(&panel_focus, cx);
                    cx.new(|_| EmptyRowFixture {
                        clicks,
                        panel_focus,
                        bg_focus,
                    })
                },
            )
        })?;
        let headless = platform
            .windows()
            .first()
            .context("empty row fixture")?
            .clone();
        headless.request_frame();

        let send_key = |key: &'static str, is_held: bool| -> Result<()> {
            headless.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse(key)?,
                is_held,
                prefer_character_input: false,
            }));
            headless.request_frame();
            Ok(())
        };

        let (panel_focus, bg_focus) = app.update(|cx| {
            window.update(cx, |view, _, _| {
                (view.panel_focus.clone(), view.bg_focus.clone())
            })
        })?;

        send_key("tab", false)?;
        let link_focus = app.update(|cx| window.update(cx, |_, window, cx| window.focused(cx)))?;
        assert!(link_focus.is_some());
        assert_ne!(link_focus.as_ref(), Some(&panel_focus));
        assert_ne!(link_focus.as_ref(), Some(&bg_focus));

        headless.request_frame();
        let kept_focus = app.update(|cx| window.update(cx, |_, window, cx| window.focused(cx)))?;
        assert_eq!(kept_focus, link_focus);

        // Repeated Tab and Shift+Tab cycle only between the panel and link button.
        send_key("tab", false)?;
        let after_second_tab =
            app.update(|cx| window.update(cx, |_, window, cx| window.focused(cx)))?;
        assert_eq!(after_second_tab.as_ref(), Some(&panel_focus));
        assert_ne!(after_second_tab.as_ref(), Some(&bg_focus));

        send_key("shift-tab", false)?;
        let after_shift_tab =
            app.update(|cx| window.update(cx, |_, window, cx| window.focused(cx)))?;
        assert_eq!(after_shift_tab, link_focus);

        for (key, is_held, expected) in [
            ("enter", false, 1),
            ("space", false, 2),
            ("enter", true, 2),
            ("space", true, 2),
            ("cmd-enter", false, 2),
            ("ctrl-space", false, 2),
        ] {
            send_key(key, is_held)?;
            assert_eq!(clicks.get(), expected, "{key} held={is_held}");
        }
        Ok(())
    }

    #[test]
    fn non_template_menu_panel_tab_does_not_escape_to_background_control() -> Result<()> {
        struct NonTemplateMenuFixture {
            panel_focus: FocusHandle,
            bg_focus: FocusHandle,
            closed: Rc<Cell<bool>>,
        }

        impl Render for NonTemplateMenuFixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let closed = self.closed.clone();
                div()
                    .size_full()
                    .child(crate::sidebar::popover::menu_panel(
                        div().id("non-template-menu").size(px(120.0)),
                        self.panel_focus.clone(),
                        move |_, _| closed.set(true),
                    ))
                    .child(
                        div()
                            .id("non-template-bg-stop")
                            .track_focus(&self.bg_focus)
                            .tab_stop(true)
                            .size(px(24.0)),
                    )
            }
        }

        let platform = HeadlessPlatform::new(320, 160, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            playground::register_bundled_fonts(cx).expect("register bundled fonts");
        });
        let closed = Rc::new(Cell::new(false));
        let window = app.update(|cx| {
            let closed = closed.clone();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(320.0), px(160.0)),
                    ))),
                    ..WindowOptions::default()
                },
                move |window, cx| {
                    let panel_focus = cx.focus_handle();
                    let bg_focus = cx.focus_handle().tab_stop(true).tab_index(0);
                    window.focus(&panel_focus, cx);
                    cx.new(|_| NonTemplateMenuFixture {
                        panel_focus,
                        bg_focus,
                        closed,
                    })
                },
            )
        })?;
        let headless = platform
            .windows()
            .first()
            .context("non-template menu fixture")?
            .clone();
        headless.request_frame();

        let (panel_focus, bg_focus) = app.update(|cx| {
            window.update(cx, |view, _, _| {
                (view.panel_focus.clone(), view.bg_focus.clone())
            })
        })?;

        for key in ["tab", "shift-tab"] {
            headless.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse(key)?,
                is_held: false,
                prefer_character_input: false,
            }));
            headless.request_frame();
            let focused = app.update(|cx| window.update(cx, |_, window, cx| window.focused(cx)))?;
            assert_eq!(focused.as_ref(), Some(&panel_focus), "{key}");
            assert_ne!(focused.as_ref(), Some(&bg_focus), "{key}");
            assert!(!closed.get(), "{key}");
        }

        headless.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke::parse("escape")?,
            is_held: false,
            prefer_character_input: false,
        }));
        headless.request_frame();
        assert!(closed.get());
        Ok(())
    }
}
