//! The `0.27.5` `CreateWorkspaceDialog`: the workspace menu and Quick Search ask for the name of
//! a new workspace before they create it.

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use blocksuite_editor::inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte};
use ui::{
    AnyElement, App, Bounds, Context, Div, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Pixels, Render, StatefulInteractiveElement, Styled,
    Window, canvas, div, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use crate::{
    DesktopFlexExt as _, DesktopModal, DesktopPalette,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmModal, ConfirmSnapshots, OverlayScroll,
        dialog_colors,
    },
    theme_shadow, theme_tokens_for, token_color,
    widgets::{
        single_line_ime,
        single_line_input::{LineStyle, SingleLineCore, SingleLineHost, SingleLineInput},
    },
    workbench::DesktopShellView,
};

const ID: &str = "desktop.create_workspace_modal";
const FORM: &str = "desktop.create_workspace_modal.form";
/// The `maxLength` of the name input, in UTF-16 units.
const NAME_MAX_LEN: usize = 64;
/// The height of the `Workspace type` trigger: a 24 px line, 10 px padding, and a 1 px border.
const TRIGGER_HEIGHT: f32 = 46.0;

/// The form of an open dialog. It lives while the dialog renders.
pub(crate) struct CreateWorkspaceForm {
    field: SingleLineInput,
    input: FocusHandle,
    trigger: FocusHandle,
    buttons: ConfirmFocus,
    scroll: OverlayScroll,
    menu_open: bool,
    /// The window bounds of the card and of the type trigger in the last frame.
    card: Rc<Cell<Bounds<Pixels>>>,
    trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    theme: ThemeMode,
}

impl CreateWorkspaceForm {
    fn name(&self) -> &str {
        self.field.core.buffer.text()
    }

    /// The focus stops in `Tab` order. `Create` takes the focus only with a name.
    fn stops(&self) -> Vec<&FocusHandle> {
        let mut stops = vec![
            &self.buttons.close,
            &self.input,
            &self.trigger,
            &self.buttons.cancel,
        ];
        if !self.name().is_empty() {
            stops.push(&self.buttons.confirm);
        }
        stops
    }

    /// Cuts a name past `maxLength`, as a browser input does after a paste or a commit.
    fn clamp_name(&mut self) {
        let text = self.field.core.buffer.text();
        if self.field.core.composing() || utf16_len(text) <= NAME_MAX_LEN {
            return;
        }
        let name = text[..utf16_to_byte(text, NAME_MAX_LEN)].to_owned();
        let caret = self
            .field
            .core
            .buffer
            .shown_selection()
            .0
            .end
            .min(utf16_len(&name));
        self.field.core.buffer = Utf16ImeBuffer::new(name, false);
        self.field.core.buffer.move_caret(caret, false);
    }
}

impl Render for CreateWorkspaceForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.clamp_name();
        let palette = crate::palette_for(self.theme);
        let border = dialog_colors(self.theme).border;
        let text = self.name().to_owned();
        let field = div()
            .id("desktop.create_workspace_modal.name_input")
            .snapshot(
                ui::snap_id!("desktop.create_workspace_modal.name_input"),
                Some(ui::snap_id!("{FORM}")),
            )
            .snapshot_focused(self.input.is_focused(window))
            .snapshot_text(text)
            .relative()
            .h(px(42.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(border)
            .overflow_hidden();
        self.field.present(
            palette,
            &self.input,
            cx,
            |line| {
                field.child(
                    div()
                        .absolute()
                        .top(px(8.0))
                        .bottom(px(8.0))
                        .left(px(10.0))
                        .right(px(10.0))
                        .child(line.size_full()),
                )
            },
            |host| &mut host.field,
            false,
        )
    }
}

impl SingleLineHost for CreateWorkspaceForm {
    fn input(&self) -> &SingleLineCore {
        &self.field.core
    }
    fn input_mut(&mut self) -> &mut SingleLineCore {
        &mut self.field.core
    }
    fn line_style(&self) -> LineStyle {
        self.field.style()
    }
    fn ime_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut SingleLineCore),
    ) {
        edit(self.input_mut());
        self.field.changed(&self.input, window, cx);
        cx.notify();
    }
}
single_line_ime!(CreateWorkspaceForm);

impl DesktopShellView {
    /// Open the dialog that names a new workspace, from the workspace menu or Quick Search.
    pub(crate) fn open_create_workspace(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_arch = "wasm32")]
        crate::wasm_entry::prewarm_web_onboarding_zip();
        self.state.quick_search.close();
        self.state.peek_view.close();
        self.state.modal = Some(DesktopModal::CreateWorkspace);
        cx.notify();
    }

    /// Create a local workspace with `name` and switch to it.
    pub(crate) fn create_local_workspace(&mut self, name: String, cx: &mut Context<Self>) {
        #[cfg(target_arch = "wasm32")]
        if self.onboarding_source.bytes().is_none()
            && let Some(bytes) = crate::wasm_entry::cached_web_onboarding_zip()
        {
            self.set_onboarding_zip(Some(std::sync::Arc::new(bytes)));
        }
        let index = self.state.store.append_local_workspace(name);
        self.select_local_workspace(index, true, cx);
    }
}

fn form_action(
    shell: &Entity<DesktopShellView>,
    form: &Entity<CreateWorkspaceForm>,
    create: bool,
) -> ConfirmAction {
    let (shell, form) = (shell.clone(), form.clone());
    Rc::new(move |window, app| resolve(&shell, &form, create, window, app))
}

/// Closes an open type menu, else creates the workspace (`create`) or closes the dialog.
fn resolve(
    shell: &Entity<DesktopShellView>,
    form: &Entity<CreateWorkspaceForm>,
    create: bool,
    window: &mut Window,
    app: &mut App,
) {
    let (menu_open, name) = {
        let form = form.read(app);
        (form.menu_open, form.name().to_owned())
    };
    if menu_open {
        form.update(app, |form, cx| {
            form.menu_open = false;
            cx.notify();
        });
        return;
    }
    if create && name.is_empty() {
        return;
    }
    shell.update(app, |shell, cx| {
        if shell.state.modal != Some(DesktopModal::CreateWorkspace) {
            return;
        }
        shell.dismiss_modal(window, cx);
        if create {
            shell.create_local_workspace(name, cx);
        }
    });
}

fn set_menu(form: &Entity<CreateWorkspaceForm>, open: bool, app: &mut App) {
    form.update(app, |form, cx| {
        form.menu_open = open;
        cx.notify();
    });
}

/// `Tab` and `Shift+Tab` cycle through the focus stops, and `Enter` or `Space` presses the
/// focused button. The dismiss stack takes `Escape`: it closes the menu first, then the dialog. `Enter` in the name input does nothing,
/// as the `0.27.5` input has no `onEnter`.
fn handle_key(
    shell: &Entity<DesktopShellView>,
    form: &Entity<CreateWorkspaceForm>,
    event: &KeyDownEvent,
    window: &mut Window,
    app: &mut App,
) {
    let modifiers = &event.keystroke.modifiers;
    let key = event.keystroke.key.as_str();
    let state = form.read(app);
    let input_focused = state.input.is_focused(window);
    let handled = match key {
        "tab" if modifiers.number_of_modifiers() == u8::from(modifiers.shift) => {
            let stops = state.stops();
            let current = stops.iter().position(|stop| stop.is_focused(window));
            let len = stops.len();
            let next = match (current, modifiers.shift) {
                (Some(index), true) => (index + len - 1) % len,
                (Some(index), false) => (index + 1) % len,
                (None, true) => len - 1,
                (None, false) => 0,
            };
            let next = stops[next].clone();
            set_menu(form, false, app);
            window.focus(&next, app);
            true
        }
        "enter" | "space" | " " if !modifiers.modified() && !event.is_held && !input_focused => {
            let buttons = state.buttons.clone();
            if state.menu_open || state.trigger.is_focused(window) {
                let open = !state.menu_open;
                set_menu(form, open, app);
            } else if buttons.close.is_focused(window) || buttons.cancel.is_focused(window) {
                resolve(shell, form, false, window, app);
            } else if buttons.confirm.is_focused(window) {
                resolve(shell, form, true, window, app);
            }
            true
        }
        _ => false,
    };
    if handled {
        window.prevent_default();
        app.stop_propagation();
    }
}

/// Keeps the window bounds of the element that it fills.
fn measure(cell: &Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    let cell = Rc::clone(cell);
    canvas(move |bounds, _, _| cell.set(bounds), |_, (), _, _| {})
        .absolute()
        .inset_0()
}

fn section(label: &'static str, snapshot: ui::SnapshotId, input: AnyElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .py(px(12.0))
        .child(
            div()
                .snapshot(snapshot, Some(ui::snap_id!("{FORM}")))
                .snapshot_text(label)
                .text_size(px(ui_tokens::TYPOGRAPHY.font_sm_px))
                .line_height(px(22.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        )
        .child(input)
}

/// Render the open dialog over the whole window.
pub(crate) fn render(
    shell: &DesktopShellView,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let theme = shell.state.theme;
    let palette = crate::palette_for(theme);
    let locale = shell.state.locale();
    let form = window.use_keyed_state(ID, cx, move |window, cx| {
        let input = cx.focus_handle();
        window.focus(&input, cx);
        let mut field = SingleLineInput::new(
            String::new(),
            Key::DesktopCreateWorkspaceNamePlaceholder.t(locale),
        );
        field.size = px(15.0);
        field.consume_commands = true;
        CreateWorkspaceForm {
            field,
            input,
            trigger: cx.focus_handle(),
            buttons: ConfirmFocus::new(cx),
            scroll: OverlayScroll::default(),
            menu_open: false,
            card: Rc::default(),
            trigger_bounds: Rc::default(),
            theme,
        }
    });
    form.update(cx, |form, _| form.theme = theme);
    let entity = cx.entity();
    let border = dialog_colors(theme).border;
    let icon = token_color(theme_tokens_for(theme), "--affine-v2-icon-primary");
    let open = form.read(cx).menu_open;
    let (arrow_turn, _) = crate::motion::scalar(
        "desktop.create_workspace_modal.type.arrow",
        if open { 1.0 } else { 0.0 },
        ui_kit::motion::CHEVRON_ROTATE,
        window,
        cx,
    );
    let state = form.read(cx);
    let (menu_open, writable) = (state.menu_open, !state.name().is_empty());
    let local = Key::DesktopCreateWorkspaceLocalStorage.t(locale);

    let toggle = {
        let form = form.clone();
        move |_: &ui::ClickEvent, window: &mut Window, app: &mut App| {
            let (open, trigger) = {
                let form = form.read(app);
                (!form.menu_open, form.trigger.clone())
            };
            window.focus(&trigger, app);
            set_menu(&form, open, app);
        }
    };
    let trigger = div()
        .id("desktop.create_workspace_modal.type")
        .snapshot(
            ui::snap_id!("desktop.create_workspace_modal.type"),
            Some(ui::snap_id!("{FORM}")),
        )
        .snapshot_text(local)
        .snapshot_focused(state.trigger.is_focused(window))
        .track_focus(&state.trigger)
        .tab_index(0)
        .relative()
        .flex()
        .items_center()
        .justify_between()
        .h(px(TRIGGER_HEIGHT))
        .p(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .text_size(px(15.0))
        .line_height(px(24.0))
        .font_weight(FontWeight::MEDIUM)
        .on_click(toggle)
        .child(local)
        .child(ui_kit::rotated(
            svg()
                .snapshot(
                    ui::snap_id!("desktop.create_workspace_modal.type.arrow"),
                    Some(ui::snap_id!("{ID}")),
                )
                .data(icons::ARROW_DOWN_SMALL.svg.as_bytes())
                .size(px(16.0))
                .flex_shrink(0.0)
                .text_color(icon),
            arrow_turn * std::f32::consts::PI,
        ));
    let trigger = div()
        .relative()
        .child(trigger)
        .child(measure(&state.trigger_bounds));

    let content = div()
        .snapshot(ui::snap_id!("{FORM}"), Some(ui::snap_id!("{ID}")))
        .flex()
        .flex_col()
        .flex_shrink(0.0)
        .pt(px(10.0))
        .pb(px(20.0))
        .child(section(
            Key::DesktopCreateWorkspaceNameLabel.t(locale),
            ui::snap_id!("desktop.create_workspace_modal.name_label"),
            form.clone().into_any_element(),
        ))
        .child(section(
            Key::DesktopCreateWorkspaceTypeLabel.t(locale),
            ui::snap_id!("desktop.create_workspace_modal.type_label"),
            trigger.into_any_element(),
        ));

    let dismiss = form_action(&entity, &form, false);
    let viewport = window.viewport_size();
    let card = ConfirmModal {
        ids: ConfirmIds {
            dialog: ID,
            close: "desktop.create_workspace_modal.close",
            cancel: "desktop.create_workspace_modal.cancel",
            confirm: "desktop.create_workspace_modal.create",
            close_icon: ui::snap_id!("desktop.create_workspace_modal.close.icon"),
            title: ui::snap_id!("desktop.create_workspace_modal.title"),
            body: ui::snap_id!("desktop.create_workspace_modal.body"),
            description: ui::snap_id!("desktop.create_workspace_modal.description"),
        },
        title: Key::DesktopCreateWorkspaceTitle.t(locale).into(),
        description: Key::DesktopCreateWorkspaceDescription.t(locale).into(),
        confirm_label: Key::ShellWorkbenchCreate.t(locale).into(),
        language: &shell.state.display_language,
        writable,
        focus: &state.buttons,
        scroll: &state.scroll,
        entity: entity.entity_id(),
        viewport: (viewport.width.into(), viewport.height.into()),
        theme,
        palette,
        dismiss: dismiss.clone(),
        confirm: form_action(&entity, &form, true),
    }
    .render_primary_with_content(
        Key::ShellWorkbenchCancel.t(locale),
        ConfirmSnapshots {
            dialog: ui::snap_id!("{ID}"),
            close: ui::snap_id!("desktop.create_workspace_modal.close"),
            cancel: ui::snap_id!("desktop.create_workspace_modal.cancel"),
            confirm: ui::snap_id!("desktop.create_workspace_modal.create"),
        },
        content.into_any_element(),
        Some(window),
    )
    .child(measure(&state.card))
    .children(menu_open.then(|| type_menu(&form, state, (theme, palette), local, icon)));

    let keys = {
        let (shell, form) = (entity.clone(), form.clone());
        move |event: &KeyDownEvent, window: &mut Window, app: &mut App| {
            handle_key(&shell, &form, event, window, app)
        }
    };
    crate::confirm_modal::float_confirm(
        div()
            .id("desktop.create_workspace_modal.layer")
            .track_focus(&shell.settings_focus)
            .on_key_down(keys),
        "desktop.create_workspace_modal.backdrop",
        card,
        (palette, viewport),
        (&dismiss, false),
    )
}

/// The open `Workspace type` menu below its trigger, over a layer of the dismiss stack that takes
/// the presses beside it and closes it, as the modal Web menu does.
fn type_menu(
    form: &Entity<CreateWorkspaceForm>,
    state: &CreateWorkspaceForm,
    (theme, palette): (ThemeMode, DesktopPalette),
    label: &'static str,
    icon: ui::Hsla,
) -> ui_kit::DismissLayer {
    let panel = token_color(
        theme_tokens_for(theme),
        "--affine-v2-layer-background-overlayPanel",
    );
    let (card, trigger) = (state.card.get(), state.trigger_bounds.get());
    let select = {
        let form = form.clone();
        move |_: &ui::ClickEvent, window: &mut Window, app: &mut App| {
            app.stop_propagation();
            let trigger = form.read(app).trigger.clone();
            set_menu(&form, false, app);
            window.focus(&trigger, app);
        }
    };
    let item = div()
        .id("desktop.create_workspace_modal.type_menu.local")
        .snapshot(
            ui::snap_id!("desktop.create_workspace_modal.type_menu.local"),
            Some(ui::snap_id!("desktop.create_workspace_modal.type_menu")),
        )
        .snapshot_text(label)
        .flex()
        .items_center()
        .gap(px(8.0))
        .p(px(4.0))
        .rounded(px(4.0))
        .line_height(px(22.0))
        .cursor_pointer()
        .hover(move |style| style.bg(palette.hover_color))
        .on_click(select)
        .child(icon_svg(icons::LOCAL_WORKSPACE.svg, icon))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(icon_svg(icons::DONE.svg, icon));
    let menu = div()
        .id("desktop.create_workspace_modal.type_menu")
        .snapshot(
            ui::snap_id!("desktop.create_workspace_modal.type_menu"),
            Some(ui::snap_id!("{FORM}")),
        )
        .occlude()
        .absolute()
        .left(trigger.left() - card.left())
        .top(trigger.bottom() - card.top() + px(4.0))
        .w(trigger.size.width.min(px(432.0)))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .p(px(8.0))
        .rounded(px(8.0))
        .bg(panel)
        .shadow(theme_shadow(theme, "--affine-menu-shadow"))
        .text_size(px(ui_tokens::TYPOGRAPHY.font_sm_px))
        .text_color(palette.text_primary)
        .child(item);
    let layer = div()
        .id("desktop.create_workspace_modal.type_menu.layer")
        .absolute()
        .inset_0()
        .occlude();
    let form = form.clone();
    ui_kit::dismiss_layer(
        "desktop.create_workspace_modal.type_menu.dismiss",
        crate::confirm_modal::backdrop_press(layer).child(menu),
        move |_, app| set_menu(&form, false, app),
    )
}

fn icon_svg(data: &'static str, color: ui::Hsla) -> ui::Svg {
    svg()
        .data(data.as_bytes())
        .size(px(20.0))
        .flex_shrink(0.0)
        .text_color(color)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use ui::{
        AnyWindowHandle, AppContext, Application, ApplicationHandle, HeadlessPlatform,
        HeadlessWindow, Keystroke, PlatformInputHandler, PlatformWindow, WindowBounds,
        WindowHandle, WindowOptions, point, size,
    };

    use super::*;
    use crate::{DesktopAppState, register_desktop_fonts};

    struct Shell {
        app: ApplicationHandle,
        handle: WindowHandle<DesktopShellView>,
        window: HeadlessWindow,
        platform: Rc<HeadlessPlatform>,
    }

    impl Shell {
        fn new(theme: ThemeMode) -> Self {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            let state = DesktopAppState::seed_showcase(theme, "2026-12-14");
                            DesktopShellView::new(state, cx)
                        })
                    },
                )
                .expect("desktop window")
            });
            let window = platform.windows().into_iter().next().expect("window");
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

        fn bounds(&self, id: &str) -> Option<ui::harness::SnapshotRect> {
            self.shell(|_, window, _| {
                (window.frame_snapshot().elements.get(id)).map(|element| element.bounds)
            })
        }

        fn has(&self, id: &str) -> bool {
            self.bounds(id).is_some()
        }

        fn click(&self, id: &str) {
            let b = self.bounds(id).unwrap_or_else(|| panic!("missing {id}"));
            self.click_at(b.x + b.width * 0.5, b.y + b.height * 0.5);
        }

        fn click_at(&self, x: f32, y: f32) {
            self.window.simulate_click(point(px(x), px(y)));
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

        fn input(&self, f: impl FnOnce(&mut PlatformInputHandler)) {
            let mut window = self.window.clone();
            let mut handler = window.take_input_handler().expect("name input handler");
            f(&mut handler);
            window.set_input_handler(handler);
            self.frame();
        }

        fn open(&self) {
            self.click("desktop.sidebar.workspace_switcher");
            self.click("desktop.sidebar.create_workspace");
        }

        fn modal_open(&self) -> bool {
            self.shell(|shell, _, _| shell.state.modal == Some(DesktopModal::CreateWorkspace))
        }

        fn name(&self) -> String {
            self.shell(|_, window, _| {
                let frame = window.frame_snapshot();
                let input = &frame.elements["desktop.create_workspace_modal.name_input"];
                input.text.as_deref().unwrap_or_default().to_owned()
            })
        }

        fn focused(&self) -> Option<String> {
            self.shell(|_, window, _| {
                let frame = window.frame_snapshot();
                let mut ids = frame.elements.iter().filter(|(_, e)| e.focused);
                ids.next().map(|(id, _)| id.to_string())
            })
        }

        fn workspaces(&self) -> Vec<String> {
            self.shell(|shell, _, _| {
                (shell.state.store.workspaces.iter())
                    .map(|workspace| workspace.name.clone())
                    .collect()
            })
        }
    }

    #[test]
    fn dialog_layout_texts_and_audit_follow_the_web_dialog() {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let app = Shell::new(theme);
            let before = app.workspaces();
            app.open();
            assert!(app.modal_open());
            assert_eq!(app.workspaces(), before, "opening creates nothing");
            app.shell(|_, window, _| {
                let frame = window.frame_snapshot();
                let violations = ui::audit_frame_snapshot(frame);
                assert!(violations.is_empty(), "{theme:?}: {violations:?}");
                let text = |id: &str| frame.elements[id].text.as_deref().map(str::to_owned);
                for (id, label) in [
                    (
                        "desktop.create_workspace_modal.title",
                        "Name your workspace",
                    ),
                    (
                        "desktop.create_workspace_modal.name_label",
                        "Workspace name",
                    ),
                    (
                        "desktop.create_workspace_modal.type_label",
                        "Workspace type",
                    ),
                    ("desktop.create_workspace_modal.type", "Local storage"),
                    ("desktop.create_workspace_modal.cancel", "Cancel"),
                    ("desktop.create_workspace_modal.create", "Create"),
                ] {
                    assert_eq!(text(id).as_deref(), Some(label), "{id}");
                }
                let card = frame.elements[ID].bounds;
                assert_eq!((card.width, card.x), (480.0, 400.0));
                let input = frame.elements["desktop.create_workspace_modal.name_input"].bounds;
                let trigger = frame.elements["desktop.create_workspace_modal.type"].bounds;
                assert_eq!((input.x, input.width, input.height), (424.0, 432.0, 42.0));
                assert_eq!((trigger.width, trigger.height), (432.0, TRIGGER_HEIGHT));
                assert_eq!(
                    trigger.y - (input.y + input.height),
                    12.0 + 22.0 + 8.0 + 12.0
                );
            });
            assert_eq!(
                app.focused().as_deref(),
                Some("desktop.create_workspace_modal.name_input"),
                "the name input takes the focus"
            );
            if let Some(dir) = std::env::var_os("AFFINE_CREATE_WORKSPACE_EVIDENCE") {
                app.input(|input| input.replace_text_in_range(None, "Research"));
                app.shell(|_, window, _| {
                    let path = std::path::Path::new(&dir).join(format!("after-{theme:?}.png"));
                    window.render_to_image().unwrap().save(path).unwrap();
                });
            }
        }
    }

    #[test]
    fn closing_paths_and_keys_create_nothing_until_create_with_a_name() {
        type Step = fn(&Shell);
        let close: [(&str, Step); 5] = [
            ("escape", |app| app.key("escape")),
            ("cancel", |app| {
                app.click("desktop.create_workspace_modal.cancel")
            }),
            ("close", |app| {
                app.click("desktop.create_workspace_modal.close")
            }),
            ("backdrop", |app| app.click_at(20.0, 780.0)),
            ("tab to cancel and enter", |app| {
                for _ in 0..2 {
                    app.key("tab");
                }
                assert_eq!(
                    app.focused().as_deref(),
                    Some("desktop.create_workspace_modal.cancel")
                );
                app.key("enter");
            }),
        ];
        for (label, step) in close {
            let app = Shell::new(ThemeMode::Light);
            let before = app.workspaces();
            app.open();
            app.input(|input| input.replace_text_in_range(None, "Draft"));
            step(&app);
            assert!(!app.modal_open(), "{label} closes the dialog");
            assert_eq!(app.workspaces(), before, "{label} creates nothing");
        }

        let app = Shell::new(ThemeMode::Light);
        let before = app.workspaces();
        app.open();
        // `Create` stays disabled and out of the `Tab` order without a name.
        for expected in [
            "desktop.create_workspace_modal.type",
            "desktop.create_workspace_modal.cancel",
            "desktop.create_workspace_modal.close",
            "desktop.create_workspace_modal.name_input",
        ] {
            app.key("tab");
            assert_eq!(app.focused().as_deref(), Some(expected));
        }
        app.click("desktop.create_workspace_modal.create");
        assert!(app.modal_open());
        app.click("desktop.create_workspace_modal.name_input");
        // An input method composes and `Escape` cancels only the composition.
        app.input(|input| input.replace_and_mark_text_in_range(None, "ni", None));
        app.key("escape");
        assert!(app.modal_open());
        assert_eq!(app.name(), "");
        // `maxLength` keeps 64 UTF-16 units, and `Enter` in the input creates nothing.
        app.input(|input| input.replace_text_in_range(None, &"a".repeat(70)));
        assert_eq!(app.name(), "a".repeat(NAME_MAX_LEN));
        app.key("enter");
        assert!(app.modal_open());
        app.input(|input| input.replace_text_in_range(Some(0..64), "Team Space"));
        app.click("desktop.create_workspace_modal.create");
        assert!(!app.modal_open());
        let after = app.workspaces();
        assert_eq!(after.len(), before.len() + 1);
        assert_eq!(after.last().map(String::as_str), Some("Team Space"));
        app.shell(|shell, _, _| {
            assert_eq!(shell.state.store.active_workspace().name, "Team Space");
        });
    }

    #[test]
    fn type_menu_closes_before_the_dialog_and_a_reopened_dialog_starts_empty() {
        let app = Shell::new(ThemeMode::Light);
        app.open();
        let menu = "desktop.create_workspace_modal.type_menu";
        let close_menu: [(&str, fn(&Shell)); 3] = [
            ("escape", |app| app.key("escape")),
            ("press beside", |app| {
                app.click("desktop.create_workspace_modal.title")
            }),
            ("item", |app| {
                app.click("desktop.create_workspace_modal.type_menu.local")
            }),
        ];
        for (label, step) in close_menu {
            app.click("desktop.create_workspace_modal.type");
            assert!(app.has(menu), "{label}: the trigger opens the menu");
            let (trigger, list) = (
                app.bounds("desktop.create_workspace_modal.type").unwrap(),
                app.bounds(menu).unwrap(),
            );
            assert_eq!((list.x, list.width), (trigger.x, trigger.width));
            assert_eq!(list.y, trigger.y + trigger.height + 4.0);
            assert_eq!(list.height, 46.0);
            app.shell(|_, window, _| {
                let violations = ui::audit_frame_snapshot(window.frame_snapshot());
                assert!(violations.is_empty(), "{label}: {violations:?}");
            });
            step(&app);
            assert!(!app.has(menu), "{label} closes the menu");
            assert!(app.modal_open(), "{label} keeps the dialog");
        }
        // The chosen item gives the focus back to the trigger.
        app.key("tab");
        assert_eq!(
            app.focused().as_deref(),
            Some("desktop.create_workspace_modal.cancel")
        );
        app.key("shift-tab");
        app.key("enter");
        assert!(app.has(menu), "Enter on the focused trigger opens the menu");

        // A closed dialog drops its draft and menu, and opens again on an empty, focused input.
        app.click("desktop.create_workspace_modal.name_input");
        app.click("desktop.create_workspace_modal.name_input");
        app.input(|input| input.replace_text_in_range(None, "Draft"));
        app.click("desktop.create_workspace_modal.type");
        assert!(app.has(menu));
        app.key("escape");
        app.key("escape");
        assert!(!app.modal_open());
        app.open();
        assert!(!app.has(menu));
        assert_eq!(app.name(), "");
        assert_eq!(
            app.focused().as_deref(),
            Some("desktop.create_workspace_modal.name_input")
        );
    }
}
