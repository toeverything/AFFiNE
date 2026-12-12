use std::rc::Rc;

use affine_i18n::Key;
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use playground::EditorFontStyle::{Custom, Mono, Sans, Serif};
use ui::{
    Anchor, App, AppContext, Div, Entity, FontWeight, InteractiveElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, anchored, deferred,
    div, point, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_kit::VirtualList;
use ui_tokens::icons;

use super::{
    FocusStops, MODAL_ID, SettingsModal, SettingsTextInput, button, control_row, focus_stop, picker,
};
use crate::{DesktopFlexExt, DesktopShellView};

const TRIGGER_ID: &str = "desktop.settings.font.family";
const MENU_ID: &str = "desktop.settings.font.family.menu";
const SEARCH_ID: &str = "desktop.settings.font.family.search";
const MENU_WIDTH: f32 = 250.0;
const LIST_HEIGHT: f32 = 330.0;
const ROW_HEIGHT: f32 = 46.0;

struct FontFamily {
    name: SharedString,
    lowercase: String,
}

impl FontFamily {
    fn new(name: String) -> Self {
        let lowercase = name.to_lowercase();
        Self {
            name: name.into(),
            lowercase,
        }
    }
}

struct FontSelector {
    fonts: Rc<[FontFamily]>,
    family: Option<SharedString>,
    preview: Option<SharedString>,
    locale: Locale,
}

struct FontMenu {
    input: Entity<SettingsTextInput>,
    focus_on_open: bool,
    fonts: Rc<[FontFamily]>,
    matches: Vec<usize>,
    highlighted: Option<usize>,
    scroll: ScrollAxis,
    _blur: ui::Subscription,
}

impl FontMenu {
    fn search(&mut self, query: &str, height: f32) {
        let query = query.to_lowercase();
        self.matches.clear();
        self.matches.extend(
            self.fonts
                .iter()
                .enumerate()
                .filter_map(|(index, font)| font.lowercase.contains(&query).then_some(index)),
        );
        self.highlighted = None;
        self.scroll = self.scroll_for_height(0.0, height);
    }

    fn move_highlight(&mut self, down: bool, height: f32) {
        if self.matches.is_empty() {
            return;
        }
        let last = self.matches.len() - 1;
        let index = match (self.highlighted, down) {
            (None, true) => 0,
            (None, false) => last,
            (Some(index), true) => (index + 1).min(last),
            (Some(index), false) => index.saturating_sub(1),
        };
        self.highlighted = Some(index);
        let top = index as f32 * ROW_HEIGHT;
        let bottom = top + ROW_HEIGHT;
        self.scroll =
            self.scroll_for_height(self.scroll.offset.min(top).max(bottom - height), height);
    }

    fn scroll_for_height(&self, offset: f32, height: f32) -> ScrollAxis {
        ScrollAxis::new(offset, self.matches.len() as f32 * ROW_HEIGHT - height)
    }

    fn active_font(&self) -> Option<SharedString> {
        self.matches
            .get(self.highlighted.unwrap_or(0))
            .map(|index| self.fonts[*index].name.clone())
    }
}

type MenuState = Option<FontMenu>;

fn dismiss(menu: &Entity<MenuState>, app: &mut App) {
    menu.update(app, |open, cx| {
        if open.take().is_some() {
            cx.notify();
        }
    });
}

fn select_font(shell: &ui::WeakEntity<DesktopShellView>, family: SharedString, app: &mut App) {
    let _ = shell.update(app, |shell, cx| {
        let before = shell.state.editor_font.clone();
        shell.state.editor_font.custom_family = Some(family);
        shell.save_editor_font_preference(&before);
        cx.notify();
    });
}

impl SettingsModal {
    pub(super) fn font_style_rows(
        &self,
        locale: Locale,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let fonts = if cfg!(target_arch = "wasm32") {
            Rc::<[FontFamily]>::from([])
        } else {
            window
                .use_keyed_state("settings-editor-system-fonts", app, |_, cx| {
                    Rc::<[FontFamily]>::from(
                        cx.text_system()
                            .all_font_names()
                            .into_iter()
                            .map(FontFamily::new)
                            .collect::<Vec<_>>(),
                    )
                })
                .read(app)
                .clone()
        };
        let pref = &self.shell.read(app).state().editor_font;
        let selected = pref.style;
        let family = pref.custom_family.clone();
        let preview = family
            .as_ref()
            .filter(|family| fonts.iter().any(|font| &font.name == *family))
            .cloned();
        let mut options = vec![
            (
                "settings-font-sans",
                ui::snap_id!("desktop.settings.font.sans"),
                Key::SettingsRowFontSans.t(locale),
                Sans,
                Some(Sans.family().into()),
            ),
            (
                "settings-font-serif",
                ui::snap_id!("desktop.settings.font.serif"),
                Key::SettingsRowFontSerif.t(locale),
                Serif,
                Some(Serif.family().into()),
            ),
            (
                "settings-font-mono",
                ui::snap_id!("desktop.settings.font.mono"),
                Key::SettingsRowFontMono.t(locale),
                Mono,
                Some(Mono.family().into()),
            ),
        ];
        if !fonts.is_empty() {
            options.push((
                "settings-font-custom",
                ui::snap_id!("desktop.settings.font.custom"),
                Key::SettingsGeneralFontCustom.t(locale),
                Custom,
                preview.clone(),
            ));
        }

        let mut rows = vec![control_row(
            Key::SettingsGeneralFontStyle.t(locale),
            Key::SettingsGeneralFontStyleDesc.t(locale),
            picker(
                &self.shell,
                self.palette,
                options,
                if selected == Custom && fonts.is_empty() {
                    Sans
                } else {
                    selected
                },
                |state, style| state.editor_font.style = style,
                stops,
                window,
                app,
            ),
            stacked,
            self.palette,
        )];
        if selected == Custom && !fonts.is_empty() {
            let trigger = self.font_selector(
                FontSelector {
                    fonts,
                    family,
                    preview,
                    locale,
                },
                stops,
                window,
                app,
            );
            rows.push(control_row(
                Key::SettingsGeneralCustomFontTitle.t(locale),
                Key::SettingsGeneralCustomFontDesc.t(locale),
                trigger,
                stacked,
                self.palette,
            ));
        }
        rows
    }

    fn font_selector(
        &self,
        selector: FontSelector,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let FontSelector {
            fonts,
            family,
            preview,
            locale,
        } = selector;
        let palette = self.palette;
        let menu = window.use_keyed_state("settings-editor-font-menu", app, |_, _| None);
        let stop = focus_stop(TRIGGER_ID, stops, window, app);
        let anchor = stop.bounds.clone();
        let return_focus = stop.handle.clone();
        let width = px(MENU_WIDTH).min(window.viewport_size().width - px(16.0));
        let height = LIST_HEIGHT.min(f32::from(window.viewport_size().height - px(66.0)).max(0.0));
        let activate_menu = menu.clone();
        let label = family
            .clone()
            .unwrap_or_else(|| Key::SettingsGeneralFontSelect.t(locale).into());
        let press_menu = menu.clone();
        let trigger_focus = return_focus.clone();
        let activate = move |window: &mut Window, app: &mut App| {
            if activate_menu.read(app).is_some() {
                dismiss(&activate_menu, app);
                window.focus(&trigger_focus, app);
                return;
            }
            let input = app.new(|cx| {
                let mut input = SettingsTextInput::new(
                    SEARCH_ID.into(),
                    ui::snap_id!("{SEARCH_ID}"),
                    String::new(),
                    Key::SettingsGeneralFontSearch.t(locale),
                    palette,
                    cx,
                );
                input.set_search_style();
                input
            });
            let focus = input.read(app).focus_handle();
            let weak = activate_menu.downgrade();
            let blur = window.on_focus_out(&focus, app, move |_, _, app| {
                if let Some(menu) = weak.upgrade() {
                    dismiss(&menu, app);
                }
            });
            activate_menu.update(app, |slot, cx| {
                let mut open = FontMenu {
                    input,
                    focus_on_open: true,
                    fonts: fonts.clone(),
                    matches: Vec::new(),
                    highlighted: None,
                    scroll: ScrollAxis::default(),
                    _blur: blur,
                };
                open.search("", height);
                *slot = Some(open);
                cx.notify();
            });
        };
        let click = activate.clone();
        let trigger = button(TRIGGER_ID)
            .w(width)
            .h(px(32.0))
            .flex_shrink(0.0)
            .justify_between()
            .gap(px(8.0))
            .px(px(10.0))
            .border_1()
            .border_color(palette.border)
            .focus_visible(move |style| style.border_color(palette.accent))
            .bg(palette.bg_surface)
            .hover(move |style| style.bg(palette.hover_overlay))
            .snapshot_text(label.clone())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when_some(preview, |el, family| el.font_family(family))
                    .child(label),
            )
            .child(
                svg()
                    .data(icons::ARROW_DOWN_SMALL.svg.as_bytes())
                    .size(px(14.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary),
            )
            .relative()
            .track_focus(&stop.handle)
            .snapshot_focused(stop.handle.is_focused(window))
            .capture_any_mouse_down(move |event, window, app| {
                if event.button == MouseButton::Left && press_menu.read(app).is_some() {
                    // Keep focus in the search until the trigger receives the click.
                    window.prevent_default();
                }
            })
            .on_click(move |_, window, app| click(window, app))
            .child(stop.probe())
            .on_key_down(move |event, window, app| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && !event.keystroke.modifiers.modified()
                {
                    stop.reveal(window);
                    activate(window, app);
                    window.prevent_default();
                    app.stop_propagation();
                }
            });

        let mut row = div().relative().child(trigger);
        let Some(open) = menu.read(app).as_ref() else {
            return row;
        };
        let input = open.input.clone();
        let search_focus = input.read(app).focus_handle();
        let focus_on_open = open.focus_on_open;
        if !focus_on_open && !search_focus.is_focused(window) {
            dismiss(&menu, app);
            return row;
        }
        let scroll = open.scroll_for_height(open.scroll.offset, height);
        if focus_on_open || scroll != open.scroll {
            menu.update(app, |slot, _| {
                if let Some(open) = slot {
                    open.focus_on_open = false;
                    open.scroll = scroll;
                }
            });
        }
        if focus_on_open {
            // The shell has already checked its modal focus for this frame.
            // The search belongs to that focus tree once the menu mounts.
            window.focus(&search_focus, app);
        }
        let Some(open) = menu.read(app).as_ref() else {
            return row;
        };
        let list = self.font_results(&menu, open, family.as_ref(), locale, height, &return_focus);
        let shell = self.shell.downgrade();
        let change = menu.downgrade();
        let submit = menu.downgrade();
        let cancel = menu.downgrade();
        let submit_focus = return_focus.clone();
        let cancel_focus = return_focus.clone();
        input.update(app, |input, _| {
            input.sync(
                "",
                false,
                palette,
                Some(Rc::new(move |query, _, app| {
                    let _ = change.update(app, |slot, cx| {
                        if let Some(open) = slot {
                            open.search(&query, height);
                            cx.notify();
                        }
                    });
                })),
                Some(Rc::new(move |_, window, app| {
                    if let Some(menu) = submit.upgrade()
                        && let Some(font) = menu.read(app).as_ref().and_then(FontMenu::active_font)
                    {
                        select_font(&shell, font, app);
                        dismiss(&menu, app);
                        window.focus(&submit_focus, app);
                    }
                })),
                Some(Rc::new(move |window, app| {
                    if let Some(menu) = cancel.upgrade() {
                        dismiss(&menu, app);
                        window.focus(&cancel_focus, app);
                    }
                })),
                window,
            );
            input.register_stop(stops);
        });
        stops.track_input(&input, None);

        let click_bounds = anchor.clone();
        let keyboard_menu = menu.clone();
        let theme = self.shell.read(app).state().theme;
        let panel = div()
            .id(MENU_ID)
            .snapshot(ui::snap_id!("{MENU_ID}"), Some(MODAL_ID))
            .occlude()
            .w(width)
            .min_w_0()
            .p(px(6.0))
            .rounded(px(8.0))
            .bg(crate::rgba_to_hsla(
                crate::theme_tokens_for(theme).background_overlay_panel,
            ))
            .border_1()
            .border_color(palette.border)
            .shadow(crate::theme_shadow(theme, "--affine-menu-shadow"))
            .flex()
            .flex_col()
            .on_mouse_down_out(move |event, window, app| {
                if !click_bounds.get().contains(&event.position) {
                    dismiss(&menu, app);
                    window.focus(&return_focus, app);
                }
            })
            .on_key_down(move |event, window, app| {
                let key = event.keystroke.key.as_str();
                if !event.keystroke.modifiers.modified() && matches!(key, "up" | "down") {
                    keyboard_menu.update(app, |slot, cx| {
                        if let Some(open) = slot {
                            open.move_highlight(key == "down", height);
                            cx.notify();
                        }
                    });
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(4.0))
                    .child(
                        svg()
                            .data(icons::SEARCH.svg.as_bytes())
                            .size(px(20.0))
                            .flex_shrink(0.0)
                            .text_color(palette.text_primary),
                    )
                    .child(input),
            )
            .child(div().h(px(1.0)).my(px(3.0)).bg(palette.border))
            .child(list);
        let target = anchor.get();
        let (corner, attach) = if window.layout_direction().is_rtl() {
            (Anchor::TopLeft, Anchor::BottomLeft)
        } else {
            (Anchor::TopRight, Anchor::BottomRight)
        };
        row = row.child(
            deferred(
                anchored()
                    .anchor(corner)
                    .attach(target, attach)
                    .offset(point(px(0.0), px(4.0)))
                    .child(panel),
            )
            .priority(10),
        );
        row
    }

    fn font_results(
        &self,
        menu: &Entity<MenuState>,
        open: &FontMenu,
        selected: Option<&SharedString>,
        locale: Locale,
        height: f32,
        trigger: &ui::FocusHandle,
    ) -> Div {
        let palette = self.palette;
        let ScrollAxis { offset, max } = open.scroll;
        let viewport =
            VirtualList::fixed(open.matches.len(), ROW_HEIGHT).window(height, offset, 0.0);
        let mut rows = div()
            .relative()
            .top(px(viewport.leading_spacer - offset))
            .flex()
            .flex_col();
        for index in viewport.visible_range {
            let name = &open.fonts[open.matches[index]].name;
            let chosen = selected == Some(name);
            let clicked = name.clone();
            let shell = self.shell.downgrade();
            let click_menu = menu.clone();
            let trigger = trigger.clone();
            let mut option = div()
                .id(("settings-editor-font-option", index))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .h(px(42.0))
                .mt(px(4.0))
                .px(px(8.0))
                .flex_shrink(0.0)
                .rounded(px(4.0))
                .cursor_pointer()
                .when(open.highlighted == Some(index), |el| {
                    el.bg(palette.hover_overlay)
                })
                .hover(move |el| el.bg(palette.hover_overlay))
                .on_click(move |_, window, app| {
                    select_font(&shell, clicked.clone(), app);
                    dismiss(&click_menu, app);
                    window.focus(&trigger, app);
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(14.0))
                                .line_height(px(22.0))
                                .font_family(name.clone())
                                .child(name.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.0))
                                .line_height(px(20.0))
                                .text_color(palette.text_secondary)
                                .child(name.clone()),
                        ),
                )
                .when(chosen, |el| {
                    el.child(
                        svg()
                            .data(icons::DONE.svg.as_bytes())
                            .size(px(20.0))
                            .flex_shrink(0.0)
                            .text_color(palette.accent),
                    )
                });
            let top = index as f32 * ROW_HEIGHT - offset;
            if top + 4.0 >= 0.0 && top + ROW_HEIGHT <= height {
                option = option
                    .snapshot(
                        ui::snap_id!("desktop.settings.font.family.option.{index}"),
                        Some(MENU_ID),
                    )
                    .snapshot_text(name.clone())
                    .snapshot_focused(open.highlighted == Some(index));
            }
            rows = rows.child(option);
        }
        if open.matches.is_empty() {
            rows = rows.child(
                div()
                    .p(px(4.0))
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(Key::SettingsGeneralFontSearchEmpty.t(locale)),
            );
        }
        let scroll_menu = menu.clone();
        div()
            .snapshot(
                ui::snap_id!("desktop.settings.font.family.results"),
                Some(MENU_ID),
            )
            .snapshot_scroll_range(point(px(0.0), px(offset)), point(px(0.0), px(max)))
            .h(px(height))
            .overflow_hidden()
            .on_scroll(move |event, _, app| {
                let (_, dy) = wheel_delta(event, height);
                scroll_menu.update(app, |slot, cx| {
                    if let Some(open) = slot
                        && open.scroll.apply(dy)
                    {
                        cx.notify();
                    }
                });
                app.stop_propagation();
            })
            .child(rows)
    }
}

#[cfg(test)]
mod tests {
    use ui::{
        Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
        PlatformWindow as _, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point, px, size,
    };
    use ui_tokens::ThemeMode;

    use super::{Custom, MENU_ID, SEARCH_ID, Sans, Serif, TRIGGER_ID};
    use crate::{
        DesktopRoute,
        settings_modal::{Page, tests::Session},
    };

    fn enter_text(session: &Session, value: &str) {
        let mut window = session.window.clone();
        let mut input = window.take_input_handler().expect("focused font search");
        input.replace_text_in_range(None, value);
        window.set_input_handler(input);
        session.run_until_parked();
    }

    #[test]
    fn custom_font_trigger_click_closes_the_menu_and_keyboard_can_open_it_again() {
        let session = Session::new(1280, 800, ThemeMode::Light);
        let menu_is_open =
            || session.shell(|_, window, _| window.frame_snapshot().elements.contains_key(MENU_ID));
        session.click(Page::Editor.id());
        session.click("desktop.settings.font.custom");
        session.click(TRIGGER_ID);
        assert!(menu_is_open());
        session.click(TRIGGER_ID);
        assert!(!menu_is_open());

        assert!(session.press_key("enter"));
        assert!(menu_is_open());
        let position = session.bounds(TRIGGER_ID).center();
        session
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Modifiers::default(),
            }));
        session
            .window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        session.run_until_parked();
        assert!(menu_is_open());
        session
            .window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        session.run_until_parked();
        assert!(!menu_is_open());

        assert!(session.press_key("space"));
        session.shell(|_, window, _| {
            assert!(window.frame_snapshot().elements[SEARCH_ID].focused);
        });
        assert!(session.press_key("tab"));
        assert!(!menu_is_open());
    }

    #[test]
    fn custom_font_wheel_reaches_and_selects_the_last_result_after_window_resize() {
        let session = Session::new(1280, 800, ThemeMode::Light);
        session.click(Page::Editor.id());
        session.click("desktop.settings.font.custom");
        session.click(TRIGGER_ID);

        let fonts = session.app.update(|cx| cx.text_system().all_font_names());
        let last = fonts.len() - 1;
        let last_id = format!("desktop.settings.font.family.option.{last}");
        let results_id = "desktop.settings.font.family.results";
        let resize = |height| {
            session.window.clone().resize(size(px(1280.0), px(height)));
            session.run_until_parked();
        };
        let wheel_to_end = || {
            session
                .window
                .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                    position: session.bounds(results_id).center(),
                    delta: ScrollDelta::Lines(point(0.0, -10_000.0)),
                    modifiers: Modifiers::default(),
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                }));
            session.run_until_parked();
        };
        let assert_last_at_end = |stage| {
            let list = session.bounds(results_id);
            let row = session.bounds(&last_id);
            let visible_height = list
                .size
                .height
                .min(px(fonts.len() as f32 * super::ROW_HEIGHT));
            assert_eq!(row.bottom(), list.top() + visible_height, "{stage}");
            session.shell(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                assert_eq!(
                    elements[last_id.as_str()].text.as_deref(),
                    Some(fonts[last].as_str()),
                    "{stage}",
                );
            });
        };

        resize(320.0);
        wheel_to_end();
        assert_last_at_end("after wheel at the shorter height");

        resize(800.0);
        assert_last_at_end("immediately after expanding");

        resize(320.0);
        wheel_to_end();
        session.click(&last_id);
        session.shell(|view, window, _| {
            assert!(!window.frame_snapshot().elements.contains_key(MENU_ID));
            assert_eq!(
                view.state.editor_font.custom_family.as_deref(),
                Some(fonts[last].as_str())
            );
        });
    }

    #[test]
    fn custom_font_search_applies_the_family_and_restores_it_from_native_preferences() {
        let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
        let path = std::env::temp_dir().join(format!("affine-font-picker-{nonce:x}.json"));
        let session = Session::new(1280, 800, ThemeMode::Light);
        session.shell(|view, _, cx| {
            view.state.bind_prefs_path(path.clone());
            view.state
                .navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
            cx.notify();
        });
        session.run_until_parked();
        session.click(Page::Editor.id());
        session.click("desktop.settings.font.custom");
        session.click(TRIGGER_ID);
        session.bounds(SEARCH_ID);
        enter_text(&session, "font-that-does-not-exist");
        session.shell(|_, window, _| {
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.font.family.option.0")
            );
        });

        assert!(session.press_key("escape"));
        session.click(TRIGGER_ID);
        enter_text(&session, "sOuRcE sErIf");

        assert!(session.press_key("down"));
        let option = "desktop.settings.font.family.option.0";
        session.shell(|_, window, _| {
            let result = &window.frame_snapshot().elements[option];
            assert_eq!(result.text.as_deref(), Some(Serif.family()));
        });
        session.click(option);
        session.shell(|view, window, cx| {
            assert!(!window.frame_snapshot().elements.contains_key(MENU_ID));
            assert_eq!(view.state.editor_font.style, Custom);
            let pane = view.state.split.panes[0].id;
            let editor = view.editor_host().pane_entity(pane).unwrap();
            assert_eq!(editor.read(cx).editor_font_family(), Serif.family());
        });

        session.click("desktop.settings.font.sans");
        session.shell(|view, window, cx| {
            assert!(!window.frame_snapshot().elements.contains_key(TRIGGER_ID));
            assert_eq!(view.state.editor_font.style, Sans);
            let pane = view.state.split.panes[0].id;
            let editor = view.editor_host().pane_entity(pane).unwrap();
            assert_eq!(editor.read(cx).editor_font_family(), Sans.family());
        });
        session.click("desktop.settings.font.custom");
        session.click(TRIGGER_ID);
        assert!(session.press_key("escape"));
        session.shell(|_, window, _| {
            let snapshot = window.frame_snapshot();
            assert!(!snapshot.elements.contains_key(MENU_ID));
            assert_eq!(
                snapshot.elements[TRIGGER_ID].text.as_deref(),
                Some(Serif.family())
            );
        });

        let restored = Session::new(1280, 800, ThemeMode::Light);
        restored.shell(|view, _, _| {
            view.state.bind_prefs_path(path.clone());
            assert_eq!(view.state.editor_font.style, Custom);
            assert_eq!(
                view.state.editor_font.custom_family.as_deref(),
                Some(Serif.family())
            );
        });
        std::fs::remove_file(path).unwrap();
    }
}
