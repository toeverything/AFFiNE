use std::rc::Rc;

use affine_i18n::Key;
use blocksuite_editor::database::{days_from_civil, weekday_from_days};
use ui::{
    App, Div, Entity, InteractiveElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_tokens::icons::{self, IconDef};

use crate::{
    DesktopFlexExt,
    widgets::menu_item::{MenuRowKind, menu_label, menu_row_box, menu_surface_base},
};

use super::{
    Commit, ControlKey, Controls, Menu, Panel, PropertiesLocation, PropertyFocusStop,
    PropertyInput, icon_secondary,
};

const DAY_STRS: [&str; 32] = [
    "", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16",
    "17", "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31",
];

impl Panel<'_> {
    pub(crate) fn custom_date_menu(
        &mut self,
        value: &str,
        save: Commit,
        ordinal: i32,
    ) -> Stateful<Div> {
        let locale = self.shell_state().locale();
        let calendar = self.date_menu(value, save.clone(), ordinal);
        let (clear, stop) =
            self.menu_control("date.clear", Key::DocPageHeaderEmpty.t(locale), None);
        let controls = self.controls.clone();
        calendar.child(activate(clear, stop, move |window, app| {
            save(String::new(), app);
            close_menu(&controls, window, app);
        }))
    }

    pub(crate) fn date_menu(&mut self, value: &str, save: Commit, ordinal: i32) -> Stateful<Div> {
        let menu = &self.controls.read(self.app).menu;
        let on_page = matches!(self.properties.location, PropertiesLocation::PageHeader);
        let keep_open = on_page && matches!(menu, Some((Menu::Journal(_), _)));
        let year = ordinal.div_euclid(12);
        let month = ordinal.rem_euclid(12) as u32 + 1;
        let first = days_from_civil(year, month, 1);
        let next = days_from_civil(year + i32::from(month == 12), (month % 12) + 1, 1);
        let padding = i64::from(weekday_from_days(first));
        let (previous, prev_stop) =
            self.control("date.previous", "", Some(icons::ARROW_LEFT_SMALL));
        let (following, next_stop) = self.control("date.next", "", Some(icons::ARROW_RIGHT_SMALL));
        let step = |delta: i32| {
            let controls = self.controls.clone();
            move |_: &mut Window, app: &mut App| {
                controls.update(app, |state, cx| {
                    if let Some((Menu::Date { month, .. } | Menu::Journal(month), _)) =
                        &mut state.menu
                    {
                        *month = (*month + delta).clamp(0, 119_999);
                        cx.notify();
                    }
                });
            }
        };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(activate(previous, prev_stop, step(-1)))
            .child(self.menu_label(&format!("{year:04}-{month:02}")))
            .child(activate(following, next_stop, step(1)));
        let palette = self.properties.palette;
        let locale = self.shell_state().locale();
        let weekdays = crate::locale_format::PROPERTY_WEEKDAYS.map(|day| {
            div()
                .w(px(30.0))
                .flex()
                .justify_center()
                .text_size(px(11.0))
                .truncate()
                .text_color(palette.text_muted)
                .child(day.t(locale))
        });
        let prefix = self.properties.location.snapshot_prefix();
        let mut calendar = menu_surface_base(
            ("prop-custom-menu-date", ui::hash(&prefix)),
            self.shell_state().theme,
        )
        .w(self.menu_width())
        .p(px(4.0))
        .gap(px(2.0))
        .snapshot(ui::snap_id!("{prefix}.custom.menu.date"), None)
        .child(header)
        .child(div().flex().children(weekdays));
        let selected_date = parse_iso_date(value);
        let choices = padding + next - first;
        for week in (0..choices).step_by(7) {
            let mut strip = div().flex();
            for column in 0..7 {
                let day = week + column + 1 - padding;
                if day < 1 || day > next - first {
                    strip = strip.child(div().w(px(30.0)));
                    continue;
                }
                let day_label = SharedString::new_static(DAY_STRS[day as usize]);
                let (button, stop) = self.control(ControlKey::Day(day as i32), day_label, None);
                let mut button = button.px(px(0.0)).w(px(30.0)).justify_center();
                if selected_date == Some((year, month, day)) {
                    button = button.bg(palette.accent_soft);
                }
                let controls = self.controls.clone();
                let save = save.clone();
                strip = strip.child(activate(button, stop, move |window, app| {
                    save(format!("{year:04}-{month:02}-{day:02}"), app);
                    if !keep_open {
                        close_menu(&controls, window, app);
                    }
                }));
            }
            calendar = calendar.child(strip);
        }
        calendar
    }

    pub(crate) fn menu_trigger<'a>(
        &mut self,
        id: impl Into<ControlKey<'a>>,
        label: impl Into<SharedString>,
        glyph: IconDef,
        menu: Menu,
    ) -> Stateful<Div> {
        self.menu_trigger_with_tab_stop(id, label, glyph, menu, true)
    }

    pub(crate) fn menu_trigger_with_tab_stop<'a>(
        &mut self,
        id: impl Into<ControlKey<'a>>,
        label: impl Into<SharedString>,
        glyph: IconDef,
        menu: Menu,
        in_tab_order: bool,
    ) -> Stateful<Div> {
        let (button, stop) =
            self.build_control(id.into(), label, Some(glyph), false, false, in_tab_order);
        let controls = self.controls.clone();
        let anchor = stop.clone();
        activate(button, stop, move |_, app| {
            controls.update(app, |state, cx| {
                let same = state
                    .menu
                    .as_ref()
                    .is_some_and(|(open, s)| open == &menu && s.handle == anchor.handle);
                state.menu = (!same).then(|| (menu.clone(), anchor.clone()));
                cx.notify();
            });
        })
    }

    pub(crate) fn input<'a>(
        &mut self,
        id: impl Into<ControlKey<'a>>,
        text: &str,
        hint: &'static str,
        commit: Option<Commit>,
        multiline: bool,
    ) -> Entity<PropertyInput> {
        let key = id.into();
        let prefix = self.properties.location.snapshot_prefix();
        let palette = self.properties.palette;
        let field = self.window.use_keyed_state(
            self.properties.custom_key(self.target, key),
            self.app,
            |_, cx| {
                PropertyInput::new(
                    text.to_owned(),
                    hint,
                    ui::snap_id!("{prefix}.custom.{key}"),
                    palette,
                    commit,
                    multiline,
                    cx,
                )
            },
        );
        field.update(self.app, |field, _| field.sync_source(text, self.window));
        self.stops.push(field.read(self.app).focus_stop());
        field
    }

    pub(crate) fn menu_width(&self) -> ui::Pixels {
        px(220.0_f32.min(f32::from(self.window.viewport_size().width).max(0.0)))
    }

    pub(crate) fn control<'a>(
        &mut self,
        id: impl Into<ControlKey<'a>>,
        label: impl Into<SharedString>,
        glyph: Option<IconDef>,
    ) -> (Stateful<Div>, PropertyFocusStop) {
        self.build_control(id.into(), label, glyph, false, false, true)
    }

    pub(crate) fn control_row<'a>(
        &mut self,
        id: impl Into<ControlKey<'a>>,
    ) -> (Stateful<Div>, PropertyFocusStop) {
        self.build_control(
            id.into(),
            SharedString::new_static(""),
            None,
            false,
            false,
            true,
        )
    }

    pub(crate) fn build_control(
        &mut self,
        key: ControlKey<'_>,
        label: impl Into<SharedString>,
        glyph: Option<IconDef>,
        is_menu_row: bool,
        danger: bool,
        in_tab_order: bool,
    ) -> (Stateful<Div>, PropertyFocusStop) {
        let element_id = self.properties.custom_key(self.target, key);
        let focus = self
            .window
            .use_keyed_state(element_id.clone(), self.app, |_, cx| {
                PropertyFocusStop::new(cx)
            })
            .read(self.app)
            .clone();
        if in_tab_order {
            self.stops.push(focus.clone());
        }
        let focused = focus.handle.is_focused(self.window);
        let palette = self.properties.palette;
        let prefix = self.properties.location.snapshot_prefix();
        let snapshot = ui::snap_id!("{prefix}.custom.{key}");
        let tab_stop = self.properties.accepts_input && in_tab_order;
        let border = if focused {
            palette.accent
        } else {
            ui::transparent_black()
        };
        let label: SharedString = label.into();
        let (base, icon_el, text_el) = if is_menu_row {
            let kind = if danger {
                MenuRowKind::Danger
            } else {
                MenuRowKind::Normal
            };
            (
                menu_row_box(element_id, kind, palette).px(px(3.0)),
                glyph.map(|g| kind.icon(g.svg.as_bytes(), palette)),
                (!label.is_empty()).then(|| menu_label(label)),
            )
        } else {
            let row = div()
                .id(element_id)
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .min_h(px(28.0))
                .px(px(8.0))
                .gap(px(6.0))
                .rounded(px(6.0))
                .text_size(px(13.0))
                .text_color(palette.text_primary)
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_color));
            (
                row,
                glyph.map(|g| icon(g, icon_secondary(palette))),
                (!label.is_empty()).then(|| div().truncate().child(label)),
            )
        };
        let mut control = base
            .tab_stop(tab_stop)
            .snapshot(snapshot, None)
            .snapshot_focused(focused)
            .track_focus(&focus.set_tab_stop(tab_stop))
            .relative()
            .border_1()
            .border_color(border)
            .child(focus.measure())
            .children(icon_el)
            .children(text_el);
        control.style().justify_content = Some(ui::JustifyContent::FlexStart);
        (control, focus)
    }
}

fn parse_year_month(value: &str) -> Option<(i32, u32, &str)> {
    let (year, rest) = value.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    let (y, m) = (year.parse::<i32>().ok()?, month.parse::<u32>().ok()?);
    ((0..=9999).contains(&y) && (1..=12).contains(&m)).then_some((y, m, day))
}

fn parse_iso_date(value: &str) -> Option<(i32, u32, i64)> {
    let b = value.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || b.iter()
            .enumerate()
            .any(|(i, c)| i != 4 && i != 7 && !c.is_ascii_digit())
    {
        return None;
    }
    let (y, m, day) = parse_year_month(value)?;
    let d = day.parse::<i64>().ok()?;
    (1..=31).contains(&d).then_some((y, m, d))
}

pub(crate) fn date_month(value: &str) -> Option<i32> {
    parse_year_month(value).map(|(year, month, _)| year * 12 + month as i32 - 1)
}

pub(crate) fn icon(glyph: IconDef, color: ui::Hsla) -> ui::Svg {
    svg()
        .data(glyph.svg.as_bytes())
        .size(px(16.0))
        .flex_shrink(0.0)
        .text_color(color)
}

pub(crate) fn close_menu(controls: &Entity<Controls>, window: &mut Window, app: &mut App) -> bool {
    controls.update(app, |state, cx| {
        let Some((_, anchor)) = state.menu.take() else {
            return false;
        };
        anchor.handle.focus(window, cx);
        cx.notify();
        true
    })
}

pub(crate) fn activate(
    button: Stateful<Div>,
    stop: PropertyFocusStop,
    action: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let action = Rc::new(action);
    let keyboard = action.clone();
    button
        .on_click(move |_, window, app| {
            stop.handle.focus(window, app);
            action(window, app);
        })
        .on_key_down(move |event, window, app| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                keyboard(window, app);
                window.prevent_default();
                app.stop_propagation();
            }
        })
}
