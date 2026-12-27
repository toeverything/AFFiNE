use std::rc::Rc;

use affine_client::WorkspaceSession;
use affine_i18n::Key;
use ui::{
    Anchor, AnyElement, App, Div, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, Styled, anchored, deferred, div, point, px,
};
use ui_tokens::{
    ThemeMode,
    icons::{self, IconDef},
};

use crate::{
    DesktopFlexExt,
    locale_format::PROPERTY_KINDS,
    widgets::menu_item::{MenuRowKind, menu_divider, menu_row_box, menu_surface},
};

use super::{
    PropertyFocusStop,
    custom_rows::{
        ControlKey, Menu, Panel, Row, activate, close_menu, discard_menu, icon, property_type_icon,
    },
    property_input::PropertyInput,
    row_order::OrderedRow,
};

const VISIBILITY: [(&str, IconDef); 3] = [
    ("always-show", icons::VIEW),
    ("hide-when-empty", icons::INVISIBLE),
    ("always-hide", icons::INVISIBLE),
];

/// Move focus among menu stops with `Up`/`Down` arrow keys.
pub(super) fn attach_menu_arrow_keys<E: InteractiveElement>(
    menu: E,
    stops: Vec<PropertyFocusStop>,
) -> E {
    menu.on_key_down(move |event, window, app| {
        if stops.is_empty() || event.keystroke.modifiers.modified() {
            return;
        }
        let down = match event.keystroke.key.as_str() {
            "down" => true,
            "up" => false,
            _ => return,
        };
        let current = stops.iter().position(|stop| stop.handle.is_focused(window));
        let next = match (current, down) {
            (Some(index), true) => (index + 1) % stops.len(),
            (Some(index), false) => (index + stops.len() - 1) % stops.len(),
            (None, true) => 0,
            (None, false) => stops.len() - 1,
        };
        stops[next].handle.focus(window, app);
        window.prevent_default();
        app.stop_propagation();
    })
}

impl Panel<'_> {
    pub(super) fn render_menu<'a>(
        &mut self,
        rows: &[OrderedRow<'a>],
        visible: impl Iterator<Item = OrderedRow<'a>> + Clone,
        writable: bool,
    ) -> Option<AnyElement> {
        let state = self.controls.read(self.app);
        let (open, anchor) = state.menu.clone()?;
        let menu_focus = state.menu_focus.clone().expect("sidebar menu focus");
        let locale = self.shell_state().locale();
        let first_menu_stop = self.stops.len();
        let fallback_def = match &open {
            Menu::Edit(id) | Menu::Delete(id) => {
                crate::doc_store::DesktopDocStore::system_property_default_row(id)
            }
            _ => None,
        };
        let custom = |id: &str| {
            visible.clone().find_map(|row| match row {
                OrderedRow::Custom(row) if row.info.id == id => Some(row),
                OrderedRow::Metadata(row) if row.id == id => {
                    let def = row.definition.or(fallback_def.as_ref())?;
                    Row::new(def, "", locale)
                }
                _ => None,
            })
        };
        let content = writable
            .then(|| match open {
                Menu::Add => Some(self.add_menu(rows)),
                Menu::Edit(ref id) => custom(id).map(|row| self.edit_menu(row)),
                Menu::Delete(ref id) => custom(id).map(|row| self.delete_menu(row)),
                Menu::Date { ref id, month } => custom(id)
                    .map(|row| self.custom_date_menu(row.value, self.value_commit(id), month)),
                Menu::Journal(month) => self
                    .shell_state()
                    .store
                    .get_doc(&self.properties.doc)
                    .and_then(|entry| entry.meta.journal_date.clone())
                    .filter(|_| {
                        visible.clone().any(
                            |row| matches!(row, OrderedRow::Metadata(row) if row.kind == "journal"),
                        )
                    })
                    .map(|date| self.date_menu(&date, self.metadata_commit("journal"), month)),
            })
            .flatten();
        let Some(content) = content else {
            discard_menu(&self.controls, self.app);
            if menu_focus.contains_focused(self.window, self.app)
                || anchor.handle.is_focused(self.window)
            {
                if let Some(stop) = self.stops.last().filter(|_| writable) {
                    stop.handle.focus(self.window, self.app);
                } else {
                    self.window.blur(self.app);
                }
            }
            return None;
        };
        let bounds = anchor.bounds.get()?;
        let content = attach_menu_arrow_keys(content, self.stops[first_menu_stop..].to_vec());
        let content = if open == Menu::Add {
            super::menu_scroll::scroll_menu(
                self.properties.custom_key(self.target, "add-scroll"),
                content,
                self.stops[first_menu_stop..].to_vec(),
                (self.menu_width(), px(286.0)),
                self.window,
                self.app,
            )
        } else {
            div().child(content)
        };
        for stop in &mut self.stops[first_menu_stop..] {
            stop.bounds = anchor.bounds.clone();
        }
        if let Some(index) = self.stops[..first_menu_stop]
            .iter()
            .position(|stop| stop.handle == anchor.handle)
        {
            let count = self.stops.len() - first_menu_stop;
            self.stops[index + 1..].rotate_right(count);
        }
        let controls = self.controls.clone();
        let rtl = self.window.layout_direction() == ui::Direction::Rtl;
        let popup = anchored()
            .anchor(if rtl {
                Anchor::TopRight
            } else {
                Anchor::TopLeft
            })
            .attach(
                bounds,
                if rtl {
                    Anchor::BottomRight
                } else {
                    Anchor::BottomLeft
                },
            )
            .offset(point(px(0.0), px(4.0)))
            .child(content.track_focus(&menu_focus).on_mouse_down_out(
                move |event, window, app| {
                    if !anchor
                        .bounds
                        .get()
                        .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        close_menu(&controls, window, app);
                    }
                },
            ));
        Some(deferred(popup).priority(2).into_any_element())
    }

    pub(super) fn editable_name(
        &mut self,
        id: &str,
        label: &str,
        icon: IconDef,
        in_tab_order: bool,
    ) -> Div {
        // The focus border and padding align the icon with a read-only name.
        div().text_color(self.properties.palette.text_muted).child(
            self.menu_trigger_with_tab_stop(
                ControlKey::Field(id, "name"),
                label,
                icon,
                Menu::Edit(id.to_owned()),
                in_tab_order,
            )
            .w_full()
            .min_h(px(super::ROW_HEIGHT))
            .px(px(super::CELL_PADDING - 1.0)),
        )
    }

    pub(super) fn add_menu(&mut self, rows: &[OrderedRow<'_>]) -> Stateful<Div> {
        let locale = self.shell_state().locale();
        let palette = self.properties.palette;
        let prefix = self.properties.location.snapshot_prefix();
        let mut menu = self
            .menu("create")
            .child(self.menu_label(Key::SettingsWorkspacePropertyType.t(locale)))
            .child(menu_divider(palette));
        for &(kind, key) in &PROPERTY_KINDS {
            if !WorkspaceSession::can_create_workspace_property(kind) {
                continue;
            }
            let label = key.t(locale);
            let glyph = property_type_icon(kind);
            let added = WorkspaceSession::workspace_property_unique_id(kind).is_some_and(|id| {
                rows.iter().any(|row| match row {
                    OrderedRow::Metadata(row) => row.id == id,
                    OrderedRow::Custom(row) => row.info.id == id,
                })
            });
            if added {
                let row_kind = MenuRowKind::Normal.enabled(false);
                let item = menu_row_box(
                    self.properties
                        .custom_key(self.target, ControlKey::Field("create", kind)),
                    row_kind,
                    palette,
                )
                .px(px(3.0))
                .snapshot(ui::snap_id!("{prefix}.custom.create.{kind}"), None)
                .snapshot_text(label)
                .child(row_kind.icon(glyph.svg.as_bytes(), palette))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .child(
                            div()
                                .flex_shrink(0.0)
                                .text_size(px(12.0))
                                .text_color(palette.text_muted)
                                .child(Key::SettingsWorkspaceAdded.t(locale)),
                        ),
                );
                menu = menu.child(item);
                continue;
            }
            let (button, stop) = self.menu_control(&format!("create.{kind}"), label, Some(glyph));
            let controls = self.controls.clone();
            let shell = self.properties.shell.clone();
            let doc = self.properties.doc.clone();
            let target = self.target.clone();
            menu = menu.child(activate(button, stop, move |window, app| {
                let created = shell.update(app, |shell, cx| {
                    if target.is_readonly(shell) {
                        return None;
                    }
                    let id = shell
                        .state
                        .store
                        .create_custom_property(&doc, label, kind)?;
                    shell.flush_persistence();
                    cx.notify();
                    Some(id)
                });
                if let Some(id) = created {
                    controls.update(app, |state, cx| {
                        if let Some((menu, anchor)) = &mut state.menu {
                            *menu = Menu::Edit(id);
                            anchor.handle.focus(window, cx);
                            cx.notify();
                        }
                    });
                }
            }));
        }
        let mut has_hidden_divider = false;
        for row in rows.iter().copied().filter(|row| row.hidden()) {
            let (id, label, icon) = match row {
                OrderedRow::Custom(row) => (row.info.id.as_str(), row.label, row.icon),
                // A built-in row without a stored definition is hidden by default, and the
                // `more properties` toggle shows it.
                OrderedRow::Metadata(row) if row.definition.is_none() => continue,
                OrderedRow::Metadata(row) => (row.id, row.label, property_type_icon(row.kind)),
            };
            if !has_hidden_divider {
                menu = menu.child(menu_divider(palette));
                has_hidden_divider = true;
            }
            let (button, stop) = self.menu_control(&format!("show.{id}"), label, Some(icon));
            let controls = self.controls.clone();
            let edit = self.edit(id);
            menu = menu.child(activate(button, stop, move |window, app| {
                edit(None, Some("always-show"), false, app);
                close_menu(&controls, window, app);
            }));
        }
        menu
    }

    pub(super) fn edit_menu(&mut self, row: Row<'_>) -> Stateful<Div> {
        let locale = self.shell_state().locale();
        let edit = self.edit(&row.info.id);
        let name_row = if row.renameable() {
            let field = self.input(
                &format!("{}.edit.name", row.info.id),
                row.label,
                Key::DocHistoryUnnamed.t(locale),
                Some(Rc::new(move |value, app| {
                    edit(Some(&value), None, false, app)
                })),
                false,
            );
            self.controls.update(self.app, |state, _| {
                state.rename = Some(field.downgrade());
            });
            self.name_field(field)
        } else {
            self.controls.update(self.app, |state, _| {
                state.rename = None;
            });
            let palette = self.properties.palette;
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(8.0))
                .py(px(6.0))
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .child(icon(row.icon, super::icon_secondary(palette)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(row.label.to_owned()),
                )
        };
        let mut menu = self
            .menu("edit")
            .child(name_row)
            .child(self.menu_label(&format!(
                "{}  {}",
                Key::SettingsWorkspacePropertyType.t(locale),
                row.type_label
            )))
            .child(menu_divider(self.properties.palette));
        let palette = self.properties.palette;
        let theme = if palette.bg_canvas.l < 0.5 {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        let tokens = crate::theme_tokens_for(theme);
        let icon_primary =
            crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.text_secondary);
        for (mode, glyph) in VISIBILITY {
            let label = crate::locale_format::property_visibility_label(locale, Some(mode));
            let selected = row.info.show.as_deref().unwrap_or("always-show") == mode;
            let color = if selected {
                palette.accent
            } else {
                icon_primary
            };
            let (button, stop) = self.menu_control_row(&format!("visibility.{mode}"));
            let prefix = self.properties.location.snapshot_prefix();
            let button = button
                // The focus border supplies one pixel of the four-pixel inset.
                .pl(px(3.0))
                .gap(px(8.0))
                .child(icon(glyph, color).size(px(20.0)))
                .child(
                    div()
                        .snapshot(
                            ui::snap_id!("{prefix}.custom.visibility.{mode}.label"),
                            None,
                        )
                        .truncate()
                        .child(label),
                );
            let button = if selected {
                button
                    .text_color(palette.accent)
                    .child(div().flex_1())
                    .child(icon(icons::DONE, color).size(px(20.0)))
            } else {
                button
            };
            let edit = self.edit(&row.info.id);
            menu = menu.child(activate(button, stop, move |_, app| {
                edit(None, Some(mode), false, app);
            }));
        }
        let (button, stop) = self.danger_control(
            "delete",
            Key::SettingsWorkspaceDeleteProperty.t(locale),
            Some(icons::DELETE),
        );
        let controls = self.controls.clone();
        let id = row.info.id.clone();
        menu.child(activate(button, stop, move |window, app| {
            controls.update(app, |state, cx| {
                if let Some((menu, anchor)) = &mut state.menu {
                    anchor.handle.focus(window, cx);
                    *menu = Menu::Delete(id.clone());
                    cx.notify();
                }
            });
        }))
    }

    pub(super) fn delete_menu(&mut self, row: Row<'_>) -> Stateful<Div> {
        let locale = self.shell_state().locale();
        let (button, stop) = self.danger_control(
            "delete.confirm",
            Key::SettingsWorkspaceDeleteProperty.t(locale),
            Some(icons::DELETE),
        );
        let controls = self.controls.clone();
        let edit = self.edit(&row.info.id);
        let (cancel, cancel_stop) = self.menu_control(
            "delete.cancel",
            Key::SettingsWorkspaceCancel.t(locale),
            None,
        );
        let cancel_controls = controls.clone();
        self.menu("delete")
            .child(
                self.menu_label(&affine_i18n::settings_workspace_delete_property_desc(
                    locale, &row.label,
                )),
            )
            .child(activate(button, stop, move |window, app| {
                close_menu(&controls, window, app);
                edit(None, None, true, app);
            }))
            .child(activate(cancel, cancel_stop, move |window, app| {
                close_menu(&cancel_controls, window, app);
            }))
    }

    pub(super) fn menu(&self, id: &str) -> Stateful<Div> {
        let palette = self.properties.palette;
        let theme = self.shell_state().theme;
        let prefix = self.properties.location.snapshot_prefix();
        menu_surface(
            ("prop-custom-menu", ui::hash(&(prefix, id))),
            theme,
            palette,
        )
        .w(self.menu_width())
        .min_w(px(0.0))
        .snapshot(ui::snap_id!("{prefix}.custom.menu.{id}"), None)
    }

    pub(super) fn menu_label(&self, text: &str) -> Div {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .text_size(px(12.0))
            .text_color(self.properties.palette.text_muted)
            .child(text.to_owned())
    }

    pub(super) fn menu_control<'a>(
        &mut self,
        id: impl Into<super::custom_rows::ControlKey<'a>>,
        label: impl Into<SharedString>,
        glyph: Option<IconDef>,
    ) -> (Stateful<Div>, PropertyFocusStop) {
        self.build_control(id.into(), label, glyph, true, false, true)
    }

    pub(super) fn menu_control_row<'a>(
        &mut self,
        id: impl Into<super::custom_rows::ControlKey<'a>>,
    ) -> (Stateful<Div>, PropertyFocusStop) {
        self.build_control(
            id.into(),
            SharedString::new_static(""),
            None,
            true,
            false,
            true,
        )
    }

    pub(super) fn danger_control(
        &mut self,
        id: &'static str,
        label: impl Into<SharedString>,
        glyph: Option<IconDef>,
    ) -> (Stateful<Div>, PropertyFocusStop) {
        self.build_control(ControlKey::Dynamic(id), label, glyph, true, true, true)
    }

    fn name_field(&mut self, input: Entity<PropertyInput>) -> Div {
        input.update(self.app, |field, _| {
            field.frame_for_popover(self.properties.palette);
        });
        div().mx(px(4.0)).mt(px(4.0)).mb(px(2.0)).child(input)
    }

    fn edit(
        &self,
        id: &str,
    ) -> impl Fn(Option<&str>, Option<&str>, bool, &mut App) -> bool + use<> {
        let shell = self.properties.shell.clone();
        let target = self.target.clone();
        let doc = self.properties.doc.clone();
        let property = id.to_owned();
        move |name, visibility, delete, app| {
            shell.update(app, |shell, cx| {
                if !target.is_readonly(shell)
                    && shell
                        .state
                        .store
                        .edit_custom_property(&doc, &property, name, visibility, delete)
                {
                    shell.flush_persistence();
                    cx.notify();
                    return true;
                }
                false
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use ui::{
        AnyWindowHandle, AppContext, Application, Bounds, HeadlessPlatform, Keystroke,
        MouseMoveEvent, PlatformInput, WindowBounds, WindowOptions, point, size,
    };

    use super::*;
    use crate::{
        DesktopAppState, DesktopShellView, DocInspectorTab, register_desktop_fonts,
        widgets::menu_item::MENU_ICON_SIZE,
    };

    #[test]
    fn property_popovers_paint_name_field_focus_border_and_halo() {
        const DOC: &str = "doc-sync";
        const PREFIX: &str = "desktop.inspector.custom";

        for (theme, width) in [
            (ThemeMode::Light, 320),
            (ThemeMode::Light, 1280),
            (ThemeMode::Dark, 320),
            (ThemeMode::Dark, 1280),
        ] {
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            state.open_doc_in_active_pane(DOC);
            state.inspector_tab = Some(DocInspectorTab::Info);
            let id = state
                .store
                .create_custom_property(DOC, "Priority", "text")
                .expect("create property");
            let platform = HeadlessPlatform::new(width, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
                )
                .expect("desktop window")
            });
            let platform_window = platform.windows().pop().expect("headless window");
            platform_window.request_frame();

            let click = |id: &str| {
                let bounds = app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            window.frame_snapshot().elements[id].bounds
                        })
                        .expect("desktop view")
                });
                platform_window.simulate_click(point(
                    px(bounds.x + bounds.width / 2.0),
                    px(bounds.y + bounds.height / 2.0),
                ));
                platform_window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(0.0), px(0.0)),
                    ..Default::default()
                }));
                platform_window.request_frame();
            };
            for (menu, anchor, name) in [("edit", format!("{id}.name"), format!("{id}.edit.name"))]
            {
                let anchor = format!("{PREFIX}.{anchor}");
                let input_id = format!("{PREFIX}.{name}");
                let menu_id = format!("{PREFIX}.menu.{menu}");
                click(&anchor);
                let capture = |focused| {
                    app.update(|cx| {
                        handle
                            .update(cx, |_, window, _| {
                                let frame = window.render_to_image().expect("offscreen frame");
                                let snapshot = window.frame_snapshot();
                                let input = &snapshot.elements[&input_id];
                                assert_eq!(input.focused, focused, "{theme:?} {menu}");
                                assert_eq!(input.corner_radius, 4.0, "{theme:?} {menu}");
                                (frame, input.bounds, snapshot.elements[&menu_id].bounds)
                            })
                            .expect("desktop view")
                    })
                };
                let (resting, bounds, menu_bounds) = capture(false);
                click(&input_id);
                let (focused, focused_bounds, _) = capture(true);
                let press = |key| {
                    app.update(|cx| {
                        AnyWindowHandle::from(handle)
                            .update(cx, |_, window, cx| {
                                window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
                            })
                            .expect("desktop view");
                    });
                    platform_window.request_frame();
                };
                press("tab");
                let (blurred, blurred_bounds, _) = capture(false);
                press("escape");

                assert_eq!(bounds, focused_bounds);
                assert_eq!(bounds, blurred_bounds);
                assert_eq!(bounds.height, 30.0);
                assert_eq!(bounds.x - menu_bounds.x, 12.0);
                assert_eq!(menu_bounds.right() - bounds.right(), 12.0);
                assert_eq!(bounds.y - menu_bounds.y, 12.0);

                let x = bounds.x as u32;
                let y = bounds.y as u32;
                let w = bounds.width as u32;
                let h = bounds.height as u32;
                let primary = [30, 150, 235];
                let fill_point = (x + w / 2, y + h / 2);
                let fill = resting.get_pixel(fill_point.0, fill_point.1);
                assert_eq!(focused.get_pixel(fill_point.0, fill_point.1), fill);
                for (x, y, dx, dy) in [
                    (x + w / 2, y, 0, -1),
                    (x + w / 2, y + h - 1, 0, 1),
                    (x, y + h / 2, -1, 0),
                    (x + w - 1, y + h / 2, 1, 0),
                ] {
                    let case = format!("{theme:?} {width}px {menu} at ({x}, {y})");
                    assert_ne!(resting.get_pixel(x, y), fill, "{case} resting border");
                    assert_rgb(focused.get_pixel(x, y), primary, &case);
                    let outside = |distance| {
                        (
                            x.checked_add_signed(dx * distance).unwrap(),
                            y.checked_add_signed(dy * distance).unwrap(),
                        )
                    };
                    let (bg_x, bg_y) = outside(3);
                    let panel = resting.get_pixel(bg_x, bg_y);
                    let halo = std::array::from_fn(|i| {
                        (f32::from(panel.0[i]) * 0.70 + f32::from(primary[i]) * 0.30).round() as u8
                    });
                    assert_eq!(focused.get_pixel(bg_x, bg_y), panel, "{case} outside halo");
                    for distance in [1, 2] {
                        let (x, y) = outside(distance);
                        assert_eq!(resting.get_pixel(x, y), panel, "{case} before focus");
                        assert_eq!(blurred.get_pixel(x, y), panel, "{case} after blur");
                        assert_ne!(
                            focused.get_pixel(x, y),
                            panel,
                            "{case} halo pixel {distance}"
                        );
                        assert_rgb(focused.get_pixel(x, y), halo, &case);
                    }
                }
            }
        }
    }

    #[test]
    fn property_delete_menu_items_color_danger_only_on_hover() {
        const DOC: &str = "doc-sync";
        const PREFIX: &str = "desktop.inspector.custom";
        let hsla_rgb = |color: ui::Hsla| {
            let rgba: ui::Rgba = color.into();
            [
                (rgba.r * 255.0).round() as u8,
                (rgba.g * 255.0).round() as u8,
                (rgba.b * 255.0).round() as u8,
            ]
        };
        let is_red_ink = |px: &image::Rgba<u8>| {
            px[0] > px[1].saturating_add(25) && px[0] > px[2].saturating_add(25)
        };
        let near_rgb = |px: &image::Rgba<u8>, target: [u8; 3]| {
            px[0].abs_diff(target[0]) <= 2
                && px[1].abs_diff(target[1]) <= 2
                && px[2].abs_diff(target[2]) <= 2
        };

        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            state.open_doc_in_active_pane(DOC);
            state.inspector_tab = Some(DocInspectorTab::Info);
            let prop_id = state
                .store
                .create_custom_property(DOC, "Priority", "text")
                .expect("create property");
            let palette = crate::palette_for(theme);
            let rest_icon_expected = palette.icon_primary;
            let danger_soft_rgb = hsla_rgb(palette.danger_soft);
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
                    |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
                )
                .expect("desktop window")
            });
            let platform_window = platform.windows().pop().expect("headless window");
            platform_window.request_frame();

            let click = |id: &str| {
                let bounds = app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            window.frame_snapshot().elements[id].bounds
                        })
                        .expect("desktop view")
                });
                platform_window.simulate_click(point(
                    px(bounds.x + bounds.width / 2.0),
                    px(bounds.y + bounds.height / 2.0),
                ));
                platform_window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(0.0), px(0.0)),
                    ..Default::default()
                }));
                platform_window.request_frame();
            };

            let inspect = |id: &str| {
                app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            let bounds = window.frame_snapshot().elements[id].bounds;
                            let scene = window.rendered_scene();
                            let inside = |x: f32, y: f32| {
                                x >= bounds.x
                                    && x <= bounds.right()
                                    && y >= bounds.y
                                    && y <= bounds.bottom()
                            };
                            let icon_color = scene
                                .monochrome_sprites
                                .iter()
                                .rev()
                                .find(|sprite| {
                                    let c = sprite.bounds.center();
                                    (sprite.bounds.size.width.0 - MENU_ICON_SIZE).abs() <= 0.5
                                        && inside(c.x.0, c.y.0)
                                })
                                .expect("delete icon")
                                .color;
                            let has_soft_quad = scene.quads.iter().any(|quad| {
                                let c = quad.bounds.center();
                                inside(c.x.0, c.y.0)
                                    && quad.background == palette.danger_soft.into()
                            });
                            let image = window.render_to_image().expect("property menu frame");
                            (bounds, icon_color, has_soft_quad, image)
                        })
                        .expect("desktop view")
                })
            };

            click(&format!("{PREFIX}.{prop_id}.name"));
            for (index, item_id) in [
                format!("{PREFIX}.delete"),
                format!("{PREFIX}.delete.confirm"),
            ]
            .into_iter()
            .enumerate()
            {
                if index == 1 {
                    click(&format!("{PREFIX}.delete"));
                }
                let (bounds, rest_icon, rest_soft_quad, rest_img) = inspect(&item_id);
                assert_eq!(rest_icon, rest_icon_expected, "{theme:?} {item_id} rest");
                assert!(!rest_soft_quad, "{theme:?} {item_id} rest soft quad");
                let (x0, y0, x1, y1) = (
                    bounds.x.ceil() as u32 + 1,
                    bounds.y.ceil() as u32 + 1,
                    bounds.right().floor() as u32 - 1,
                    bounds.bottom().floor() as u32 - 1,
                );
                let mut rest_red = 0usize;
                for y in y0..y1 {
                    for x in x0..x1 {
                        if is_red_ink(rest_img.get_pixel(x, y)) {
                            rest_red += 1;
                        }
                    }
                }
                assert_eq!(rest_red, 0, "{theme:?} {item_id} resting must have 0 red");

                platform_window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(
                        px(bounds.x + bounds.width / 2.0),
                        px(bounds.y + bounds.height / 2.0),
                    ),
                    ..Default::default()
                }));
                platform_window.request_frame();

                let (_, hover_icon, hover_soft_quad, hover_img) = inspect(&item_id);
                assert_eq!(hover_icon, palette.danger, "{theme:?} {item_id} hover icon");
                assert!(hover_soft_quad, "{theme:?} {item_id} hover soft quad");
                let icon_split_x = (bounds.x + 28.0).round() as u32;
                let (mut icon_red, mut label_red, mut soft_bg) = (0usize, 0usize, 0usize);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let pixel = hover_img.get_pixel(x, y);
                        if near_rgb(pixel, danger_soft_rgb) {
                            soft_bg += 1;
                        }
                        if is_red_ink(pixel) {
                            if x < icon_split_x {
                                icon_red += 1;
                            } else {
                                label_red += 1;
                            }
                        }
                    }
                }
                assert!(soft_bg > 50, "{theme:?} {item_id} hover danger_soft fill");
                assert!(icon_red > 5, "{theme:?} {item_id} hover red icon");
                assert!(label_red > 5, "{theme:?} {item_id} hover red label");
            }
        }
    }

    fn assert_rgb(pixel: &image::Rgba<u8>, expected: [u8; 3], case: &str) {
        assert!(
            pixel.0[..3]
                .iter()
                .zip(expected)
                .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
            "{case} expected {expected:?}, got {pixel:?}"
        );
    }

    #[test]
    fn inline_controls_and_calendar_days_stay_off_menu_row_metrics() {
        const DOC: &str = "doc-sync";
        const PREFIX: &str = "desktop.inspector.custom";

        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            state.open_doc_in_active_pane(DOC);
            state.inspector_tab = Some(DocInspectorTab::Info);
            let date_id = state
                .store
                .create_custom_property(DOC, "Due", "date")
                .expect("create date property");
            let hidden_id = state
                .store
                .create_custom_property(DOC, "Hidden Note", "text")
                .expect("create hidden property");
            state
                .store
                .edit_custom_property(DOC, &hidden_id, None, Some("always-hide"), false);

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
                    |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
                )
                .expect("desktop window")
            });
            let platform_window = platform.windows().pop().expect("headless window");
            platform_window.request_frame();

            let (add_rect, more_rect, date_rect) = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let els = &window.frame_snapshot().elements;
                        (
                            els[&format!("{PREFIX}.add")].bounds,
                            els[&format!("{PREFIX}.more")].bounds,
                            els[&format!("{PREFIX}.{date_id}.calendar")].bounds,
                        )
                    })
                    .expect("desktop view")
            });
            assert_eq!(
                more_rect.x, add_rect.x,
                "{theme:?}: more toggle must align with + Add property"
            );
            assert_eq!(
                more_rect.height, add_rect.height,
                "{theme:?}: more toggle must stay an inline control"
            );

            platform_window.simulate_click(point(
                px(date_rect.x + date_rect.width / 2.0),
                px(date_rect.y + date_rect.height / 2.0),
            ));
            platform_window.request_frame();

            let (day_rect, clear_rect, img) = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let els = &window.frame_snapshot().elements;
                        let day = els[&format!("{PREFIX}.date.15")].bounds;
                        let clear = els[&format!("{PREFIX}.date.clear")].bounds;
                        let img = window.render_to_image().expect("date menu frame");
                        (day, clear, img)
                    })
                    .expect("desktop view")
            });
            if let Ok(dir) = std::env::var("AFFINE_DATE_MENU_EVIDENCE") {
                let name = match theme {
                    ThemeMode::Light => "date-menu-light.png",
                    ThemeMode::Dark => "date-menu-dark.png",
                };
                img.save(std::path::Path::new(&dir).join(name))
                    .expect("save date menu evidence");
            }
            assert_eq!(
                clear_rect.height, 30.0,
                "{theme:?}: date.clear is a menu row"
            );
            assert_eq!(day_rect.width, 30.0);

            // Day glyph ink must be horizontally centered inside its 30 px cell, not left-pinned.
            let x0 = (day_rect.x.ceil() as u32).saturating_add(1);
            let x1 = (day_rect.x + day_rect.width).floor() as u32;
            let y0 = (day_rect.y.ceil() as u32).saturating_add(1);
            let y1 = (day_rect.y + day_rect.height).floor() as u32;
            let bg = img.get_pixel(x0, y0).0;
            let (mut min_x, mut max_x) = (u32::MAX, 0u32);
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = img.get_pixel(x, y).0;
                    if (0..3).any(|c| p[c].abs_diff(bg[c]) > 30) {
                        min_x = min_x.min(x);
                        max_x = max_x.max(x);
                    }
                }
            }
            assert!(min_x < max_x, "{theme:?}: expected rendered ink for day 15");
            let ink_center = (min_x as f32 + max_x as f32) / 2.0;
            let cell_center = day_rect.x + day_rect.width / 2.0;
            assert!(
                (ink_center - cell_center).abs() <= 2.5,
                "{theme:?}: day 15 ink [{min_x}..={max_x}] center={ink_center} drifted from cell center={cell_center}"
            );
        }
    }

    #[test]
    fn add_property_menu_exposes_all_14_kinds_singleton_guard_and_viewport_bounds() {
        const DOC: &str = "doc-sync";
        const PREFIX: &str = "desktop.inspector.custom";

        for (width, height, locale, dir) in [
            (1280u32, 800u32, ui_i18n::Locale::En, ui::Direction::Ltr),
            (800, 600, ui_i18n::Locale::En, ui::Direction::Ltr),
            (800, 600, ui_i18n::Locale::Ar, ui::Direction::Rtl),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.display_language = locale.code().to_owned();
            state.open_doc_in_active_pane(DOC);
            state.inspector_tab = Some(DocInspectorTab::Info);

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
                    |window, cx| {
                        window.set_root_layout_direction(dir);
                        cx.new(|cx| DesktopShellView::new(state, cx))
                    },
                )
                .expect("desktop window")
            });
            let platform_window = platform.windows().pop().expect("headless window");
            platform_window.request_frame();

            let add_bounds = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.frame_snapshot().elements[&format!("{PREFIX}.add")].bounds
                    })
                    .expect("desktop view")
            });
            platform_window.simulate_click(point(
                px(add_bounds.x + add_bounds.width / 2.0),
                px(add_bounds.y + add_bounds.height / 2.0),
            ));
            platform_window.request_frame();

            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let els = &window.frame_snapshot().elements;
                        assert!(
                            !els.contains_key(&format!("{PREFIX}.create.name")),
                            "JS 0.27.5 add-property menu has no inline name input"
                        );
                        let menu = &els[&format!("{PREFIX}.menu.create")];
                        assert!(menu.bounds.x >= -0.5, "{width}x{height} {dir:?}: {menu:?}");
                        assert!(
                            menu.bounds.right() <= width as f32 + 0.5,
                            "{width}x{height} {dir:?}: {menu:?}"
                        );
                        assert!(menu.bounds.y >= -0.5, "{width}x{height} {dir:?}: {menu:?}");
                        assert!(
                            menu.content_mask.bottom() <= height as f32 + 0.5,
                            "{width}x{height} {dir:?}: {menu:?}"
                        );
                        let mut prev_y = f32::NEG_INFINITY;
                        for &(kind, _) in &PROPERTY_KINDS {
                            let id = format!("{PREFIX}.create.{kind}");
                            let el = els
                                .get(&id)
                                .unwrap_or_else(|| panic!("missing {id} in {width}x{height}"));
                            assert!(
                                el.bounds.y > prev_y,
                                "{id} out of 0.27.5 order: {} <= {prev_y}",
                                el.bounds.y
                            );
                            prev_y = el.bounds.y;
                        }
                    })
                    .expect("desktop view")
            });
        }

        // Verify singleton `tags` cannot be duplicated and all 13 non-singleton kinds persist.
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Dark, "2026-12-02");
        state.open_doc_in_active_pane(DOC);
        state.inspector_tab = Some(DocInspectorTab::Info);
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
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .expect("desktop window")
        });
        let platform_window = platform.windows().pop().expect("headless window");
        platform_window.request_frame();

        let click_id = |id: &str| {
            let bounds = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.frame_snapshot().elements[id].bounds
                    })
                    .expect("desktop view")
            });
            platform_window.simulate_click(point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.y + bounds.height / 2.0),
            ));
            platform_window.request_frame();
        };

        click_id(&format!("{PREFIX}.add"));
        click_id(&format!("{PREFIX}.create.tags"));
        app.update(|cx| {
            handle
                .update(cx, |view, window, _| {
                    assert!(
                        view.state
                            .store
                            .custom_property_rows(DOC)
                            .iter()
                            .all(|(row, _)| row.id != "tags"),
                        "clicking disabled Added tags must not duplicate it"
                    );
                    assert!(
                        window
                            .frame_snapshot()
                            .elements
                            .contains_key(&format!("{PREFIX}.menu.create")),
                        "clicking disabled Added tags keeps menu open"
                    );
                })
                .expect("desktop view")
        });

        // Create custom and built-in kinds directly via store + verify Menu::Edit(id) opens.
        for kind in [
            "text",
            "createdBy",
            "createdAt",
            "updatedAt",
            "docPrimaryMode",
            "journal",
            "edgelessTheme",
            "pageWidth",
            "template",
        ] {
            let open = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window
                            .frame_snapshot()
                            .elements
                            .contains_key(&format!("{PREFIX}.menu.create"))
                    })
                    .expect("desktop view")
            });
            if !open {
                let (add_bounds, add_mask) = app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            let el = &window.frame_snapshot().elements[&format!("{PREFIX}.add")];
                            (el.bounds, el.content_mask)
                        })
                        .expect("desktop view")
                });
                if add_bounds.bottom() > add_mask.bottom() {
                    platform_window.dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                        position: point(px(add_mask.x + 20.0), px(add_mask.y + 40.0)),
                        delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-300.0))),
                        ..Default::default()
                    }));
                    platform_window.request_frame();
                }
                click_id(&format!("{PREFIX}.add"));
            }
            let (target, mask) = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let el =
                            &window.frame_snapshot().elements[&format!("{PREFIX}.create.{kind}")];
                        (el.bounds, el.content_mask)
                    })
                    .expect("desktop view")
            });
            if target.bottom() > mask.bottom() {
                let first = app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            window.frame_snapshot().elements[&format!("{PREFIX}.create.tags")]
                                .bounds
                        })
                        .expect("desktop view")
                });
                platform_window.dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                    position: point(px(first.x + 20.0), px(first.y + 10.0)),
                    delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-300.0))),
                    ..Default::default()
                }));
                platform_window.request_frame();
            }
            click_id(&format!("{PREFIX}.create.{kind}"));
            app.update(|cx| {
                handle
                    .update(cx, |view, window, _| {
                        assert!(
                            view.state
                                .store
                                .custom_property_rows(DOC)
                                .iter()
                                .any(|(row, _)| row.property_type == kind),
                            "expected {kind} persisted in DesktopDocStore"
                        );
                        assert!(
                            window
                                .frame_snapshot()
                                .elements
                                .contains_key(&format!("{PREFIX}.menu.edit")),
                            "creating {kind} should open its edit menu"
                        );
                    })
                    .expect("desktop view")
            });
            app.update(|cx| {
                AnyWindowHandle::from(handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse("escape").expect("escape"), cx);
                    })
                    .expect("desktop view");
            });
            platform_window.request_frame();
        }
    }
}
