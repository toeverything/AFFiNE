//! Shared settings focus stops and form controls.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use affine_i18n::Key;
use blocksuite_editor::scroll::ScrollAxis;
use ui::{
    App, Div, ElementId, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, RenderOnce, SharedString, Stateful, StatefulInteractiveElement,
    Styled, WeakEntity, Window, div, px,
};
use ui_i18n::Locale;

use super::{MODAL_ID, SettingsTabInputs, text_input::SettingsTextInput};
use crate::{
    DesktopAppState, DesktopFlexExt, DesktopPalette, SettingsFocusStop,
    doc_store::PageWidth,
    workbench::{DesktopShellView, editor_prefs},
};

pub(super) fn update_editor_setting(
    shell: &WeakEntity<DesktopShellView>,
    app: &mut App,
    mutate: impl FnOnce(&mut DesktopAppState),
) {
    let _ = shell.update(app, |view, cx| {
        mutate(&mut view.state);
        editor_prefs::save_editor_settings_to(
            view.state.prefs_path.as_deref(),
            &view.state.editor_settings,
        );
        cx.notify();
    });
}

pub(super) use super::editor_page::{
    date_format_menu_state as settings_menu_state,
    edgeless_dropdown::text_menu as settings_text_menu,
};
pub(super) use super::scroll::scroll_area_snap;
pub(crate) use super::scroll::{ScrollRegion, scroll_area};

#[derive(Clone)]
pub(crate) struct FocusStop {
    pub(crate) handle: FocusHandle,
    pub(super) bounds: Rc<Cell<ui::Bounds<ui::Pixels>>>,
    scroll: Option<ScrollRegion>,
}

pub(super) fn focus_bounds_probe(
    bounds: Rc<Cell<ui::Bounds<ui::Pixels>>>,
) -> impl IntoElement + use<> {
    ui::canvas(move |area, _, _| bounds.set(area), |_, (), _, _| {})
        .absolute()
        .top_0()
        .left_0()
        .size_full()
}

impl FocusStop {
    pub(super) fn probe(&self) -> impl IntoElement + use<> {
        focus_bounds_probe(self.bounds.clone())
    }

    pub(super) fn reveal(&self, window: &mut Window) {
        let Some(region) = &self.scroll else {
            return;
        };
        let item = self.bounds.get();
        let viewport = region.viewport.get();
        if item.size.height <= px(0.0) || viewport.size.height <= px(0.0) {
            return;
        }
        const MARGIN: f32 = 12.0;
        let top = f32::from(item.origin.y);
        let bottom = top + f32::from(item.size.height);
        let view_top = f32::from(viewport.origin.y);
        let view_bottom = view_top + f32::from(viewport.size.height);
        let margin = MARGIN.min(f32::from(viewport.size.height - item.size.height).max(0.0) / 2.0);
        let delta = if bottom + margin > view_bottom {
            (bottom + margin) - view_bottom
        } else if top - margin < view_top {
            (top - margin) - view_top
        } else {
            0.0
        };
        if delta != 0.0 {
            let axis = region.axis.get();
            let next = ScrollAxis::new(axis.offset + delta, axis.max);
            if next.offset != axis.offset {
                region.axis.set(next);
                window.refresh();
            }
        }
    }
}

enum StopEntry {
    Single(FocusStop),
    Dynamic {
        handles: Rc<RefCell<Vec<SettingsFocusStop>>>,
        section_bounds: Rc<Cell<ui::Bounds<ui::Pixels>>>,
        scroll: Option<ScrollRegion>,
    },
}

#[derive(Default)]
pub(crate) struct FocusStops {
    entries: Vec<StopEntry>,
    scroll: Option<ScrollRegion>,
    tab_inputs: Option<SettingsTabInputs>,
}

impl FocusStops {
    pub(super) fn with_tab_inputs(tab_inputs: &SettingsTabInputs) -> Self {
        Self {
            tab_inputs: Some(tab_inputs.clone()),
            ..Self::default()
        }
    }

    pub(super) fn track_input(&self, input: &Entity<SettingsTextInput>, saved: Option<&str>) {
        if let Some(tab_inputs) = &self.tab_inputs {
            tab_inputs.track(input, saved);
        }
    }

    pub(super) fn set_scroll(&mut self, scroll: Option<ScrollRegion>) {
        self.scroll = scroll;
    }

    pub(super) fn push_dynamic(
        &mut self,
        handles: Rc<RefCell<Vec<SettingsFocusStop>>>,
    ) -> Rc<Cell<ui::Bounds<ui::Pixels>>> {
        let section_bounds = Rc::new(Cell::new(ui::Bounds::default()));
        self.entries.push(StopEntry::Dynamic {
            handles,
            section_bounds: section_bounds.clone(),
            scroll: self.scroll.clone(),
        });
        section_bounds
    }

    pub(super) fn first(&self) -> Option<FocusHandle> {
        for entry in &self.entries {
            match entry {
                StopEntry::Single(stop) => return Some(stop.handle.clone()),
                StopEntry::Dynamic { handles, .. } => {
                    if let Ok(list) = handles.try_borrow()
                        && let Some(first) = list.first()
                    {
                        return Some(first.handle().clone());
                    }
                }
            }
        }
        None
    }

    pub(crate) fn step(&self, backward: bool, window: &mut Window, app: &mut App) -> bool {
        let mut flat: Vec<FocusStop> = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            match entry {
                StopEntry::Single(stop) => flat.push(stop.clone()),
                StopEntry::Dynamic {
                    handles,
                    section_bounds,
                    scroll,
                } => {
                    if let Ok(list) = handles.try_borrow() {
                        for item in list.iter() {
                            let bounds = if item.bounds().get().size.height > px(0.0) {
                                item.bounds().clone()
                            } else {
                                section_bounds.clone()
                            };
                            flat.push(FocusStop {
                                handle: item.handle().clone(),
                                bounds,
                                scroll: scroll.clone(),
                            });
                        }
                    }
                }
            }
        }
        if flat.is_empty() {
            return false;
        }
        let current = flat.iter().position(|stop| stop.handle.is_focused(window));
        let next = if backward {
            current.map_or(
                flat.len() - 1,
                |i| {
                    if i == 0 { flat.len() - 1 } else { i - 1 }
                },
            )
        } else {
            current.map_or(0, |i| (i + 1) % flat.len())
        };
        flat[next].reveal(window);
        window.focus(&flat[next].handle, app);
        window.refresh();
        true
    }
}

pub(crate) fn focus_stop_named(
    id: ElementId,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> FocusStop {
    let key = ElementId::NamedInteger(
        SharedString::new_static("desktop.settings.focus"),
        ui::hash(&id),
    );
    let (handle, bounds) = window
        .use_keyed_state(key, app, |_, cx| {
            (cx.focus_handle(), Rc::new(Cell::new(ui::Bounds::default())))
        })
        .read(app)
        .clone();
    let stop = FocusStop {
        handle,
        bounds,
        scroll: stops.scroll.clone(),
    };
    stops.entries.push(StopEntry::Single(stop.clone()));
    stop
}

pub(crate) fn focus_stop(
    id: &'static str,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> FocusStop {
    focus_stop_named(
        ElementId::Name(SharedString::new_static(id)),
        stops,
        window,
        app,
    )
}

pub(super) fn push_focus_stop(
    handle: FocusHandle,
    bounds: Rc<Cell<ui::Bounds<ui::Pixels>>>,
    stops: &mut FocusStops,
) -> FocusStop {
    let stop = FocusStop {
        handle,
        bounds,
        scroll: stops.scroll.clone(),
    };
    stops.entries.push(StopEntry::Single(stop.clone()));
    stop
}

pub(super) fn button(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .snapshot(ui::snap_id!("{id}"), Some(ui::snap_id!("{MODAL_ID}")))
        .rounded(px(8.0))
        .flex()
        .items_center()
        .cursor_pointer()
}

pub(super) fn picker<T, C, F>(
    shell: &Entity<DesktopShellView>,
    _palette: DesktopPalette,
    choices: C,
    selected: T,
    apply: F,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> impl IntoElement + use<T, C, F>
where
    T: Copy + PartialEq + 'static,
    C: IntoIterator<
        Item = (
            &'static str,
            ui::SnapshotId,
            &'static str,
            T,
            Option<SharedString>,
        ),
    >,
    F: Fn(&mut DesktopAppState, T) + Copy + 'static,
{
    let items = choices
        .into_iter()
        .map(|(id, snap, label, value, font_family)| {
            let focus = focus_stop(id, stops, window, app);
            let shell: WeakEntity<DesktopShellView> = shell.downgrade();
            SwitchItem {
                id,
                snap,
                label,
                font_family,
                selected: selected == value,
                focus: Some(focus),
                activate: Some(Rc::new(move |app| {
                    let _ = shell.update(app, |view, cx| {
                        let before = (view.state.default_doc_mode, view.state.theme_preference);
                        let before_full_width = view.state.full_width_layout();
                        let before_font = view.state.editor_font.clone();
                        apply(&mut view.state, value);
                        view.save_preferences(before);
                        view.save_full_width_preference(before_full_width);
                        view.save_editor_font_preference(&before_font);
                        cx.notify();
                    });
                })),
            }
        })
        .collect();
    ui::ViewElement::new(SwitchGroup {
        shell: shell.clone(),
        metrics: SETTINGS_SWITCH,
        parent: Some(ui::snap_id!("{MODAL_ID}")),
        items,
    })
}

/// Renders the document `Page width` property as the Web `PropertyRadioGroup`.
pub(crate) fn page_width_picker(
    shell: &Entity<DesktopShellView>,
    doc_id: &str,
    workspace: &str,
    ids: ([&'static str; 2], Option<ui::SnapshotId>),
    full_width: bool,
    writable: bool,
    locale: Locale,
) -> impl IntoElement + use<> {
    let ([standard, full], parent) = ids;
    let items = [
        (
            standard,
            Key::DocPageHeaderStandardWidth.t(locale),
            PageWidth::Standard,
        ),
        (full, Key::DocPageHeaderFullWidth.t(locale), PageWidth::Full),
    ]
    .into_iter()
    .map(|(id, label, width)| {
        let activate: Option<ActivateHandler> = writable.then(|| {
            let shell = shell.downgrade();
            let doc_id = doc_id.to_owned();
            let workspace = workspace.to_owned();
            Rc::new(move |app: &mut App| {
                let _ = shell.update(app, |shell, cx| {
                    if shell.state.store.active_workspace().id == workspace {
                        shell.apply_doc_page_width(&doc_id, width, cx);
                    }
                });
            }) as ActivateHandler
        });
        SwitchItem {
            id,
            snap: ui::snap_id!("{id}"),
            label,
            font_family: None,
            selected: (width == PageWidth::Full) == full_width,
            focus: None,
            activate,
        }
    })
    .collect();
    ui::ViewElement::new(SwitchGroup {
        shell: shell.clone(),
        metrics: PROPERTY_SWITCH,
        parent,
        items,
    })
}

pub(super) fn description_text(text: impl Into<SharedString>, palette: DesktopPalette) -> Div {
    div()
        .text_size(px(12.0))
        .line_height(px(20.0))
        .text_color(palette.text_secondary)
        .child(text.into())
}

/// Web `SettingWrapper`: a titled group of `SettingRow`s, `24px` apart. The page drops the
/// bottom border of its last group.
pub(super) fn section(
    title: Option<&'static str>,
    rows: impl IntoIterator<Item = Div>,
    palette: DesktopPalette,
) -> Div {
    section_with_gap(title, rows, 24.0, palette)
}

/// A `SettingWrapper` of the `32px` shortcut rows, `12px` apart.
pub(super) fn list_section(
    title: Option<&'static str>,
    rows: impl IntoIterator<Item = Div>,
    palette: DesktopPalette,
) -> Div {
    section_with_gap(title, rows, 12.0, palette)
}

fn section_with_gap(
    title: Option<&'static str>,
    rows: impl IntoIterator<Item = Div>,
    gap: f32,
    palette: DesktopPalette,
) -> Div {
    div()
        .flex()
        .flex_col()
        .border_b_1()
        .border_color(palette.border)
        .pb(px(24.0))
        .children(title.map(|title| {
            div()
                .mb(px(16.0))
                .text_size(px(14.0))
                .line_height(px(22.0))
                .text_color(palette.text_secondary)
                .font_weight(FontWeight::SEMIBOLD)
                .child(title)
        }))
        .child(div().flex().flex_col().gap(px(gap)).children(rows))
}

/// Web `SettingRow`: the name and the description on the left, the control on the right,
/// both centered on one line.
pub(super) fn control_row(
    label: impl Into<SharedString>,
    description: impl Into<SharedString>,
    control: impl IntoElement,
    stacked: bool,
    palette: DesktopPalette,
) -> Div {
    let description = description.into();
    let mut text = div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap(px(4.0))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(label.into()));
    if !description.is_empty() {
        text = text.child(description_text(description, palette));
    }
    let row = div().flex().gap(px(8.0));
    (if stacked {
        row.flex_col().items_start()
    } else {
        row.items_center().justify_between()
    })
    .child(text)
    .child(control)
}

pub(super) fn control_section(
    title: &'static str,
    label: &'static str,
    description: &'static str,
    control: impl IntoElement,
    stacked: bool,
    palette: DesktopPalette,
) -> Div {
    section(
        Some(title),
        [control_row(label, description, control, stacked, palette)],
        palette,
    )
}

type ActivateHandler = Rc<dyn Fn(&mut App)>;

/// Track inset around the options of a Web `RadioGroup`.
const SWITCH_PADDING: f32 = 2.0;
const SWITCH_GROUP: &str = "desktop.switch.option";

/// Geometry of a Web `RadioGroup` variant.
#[derive(Clone, Copy)]
struct SwitchMetrics {
    width: f32,
    item_height: f32,
    radius: f32,
    gap: f32,
    weight: FontWeight,
}

/// Settings segmented choices: 28 px options in a 250 px track.
const SETTINGS_SWITCH: SwitchMetrics = SwitchMetrics {
    width: 250.0,
    item_height: 28.0,
    radius: 10.0,
    gap: 2.0,
    weight: FontWeight::SEMIBOLD,
};

/// Web `PropertyRadioGroup`: 20 px regular-weight options in a 194 px track.
const PROPERTY_SWITCH: SwitchMetrics = SwitchMetrics {
    width: 194.0,
    item_height: 20.0,
    radius: 8.0,
    gap: 4.0,
    weight: FontWeight::NORMAL,
};

struct SwitchItem {
    id: &'static str,
    snap: ui::SnapshotId,
    label: &'static str,
    font_family: Option<SharedString>,
    selected: bool,
    focus: Option<FocusStop>,
    /// `None` renders the option read-only.
    activate: Option<ActivateHandler>,
}

/// Web `RadioGroup` in the `--affine-v2-switch-*` colors of the current theme.
/// Each option takes the full track height as its hit target and paints its
/// pill inside the track padding.
struct SwitchGroup {
    shell: Entity<DesktopShellView>,
    metrics: SwitchMetrics,
    parent: Option<ui::SnapshotId>,
    items: Vec<SwitchItem>,
}

impl RenderOnce for SwitchGroup {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let mode = self.shell.read(app).state().theme;
        let tokens = crate::theme_tokens_for(mode);
        let color = |token| crate::theme_color(tokens, token, tokens.text_primary);
        let track = color("--affine-v2-switch-switchBackground-background");
        let active = color("--affine-v2-switch-buttonBackground-active");
        let hover = color("--affine-v2-switch-buttonBackground-hover");
        let text = color("--affine-v2-switch-fontColor-tertiary");
        let text_selected = color("--affine-v2-switch-fontColor-primary");
        let accent = crate::palette_for(mode).accent;
        let keyboard = window.last_input_was_keyboard();
        let m = self.metrics;
        let parent = self.parent;
        let mut group = div().w(px(m.width));
        group.style().max_size.width = Some(ui::relative(1.0).into());
        let mut sliding = false;
        if let Some(index) = self.items.iter().position(|item| item.selected) {
            let (position, active_motion) = crate::motion::scalar(
                (ElementId::from(self.items[0].id), "switch-pill"),
                index as f32,
                ui_kit::motion::SEGMENT_SLIDE,
                window,
                app,
            );
            sliding = active_motion;
            if sliding {
                let count = self.items.len() as f32;
                let opacity = self.items[index].activate.as_ref().map_or(0.6, |_| 1.0);
                group = group.relative().child(
                    ui::canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            let inset = px(SWITCH_PADDING);
                            let gap = px(m.gap);
                            let width = (bounds.size.width - inset * 2.0 - gap * (count - 1.0))
                                .max(px(0.0))
                                / count;
                            let visual_pos = if window.layout_direction().is_rtl() {
                                (count - 1.0 - position).max(0.0)
                            } else {
                                position
                            };
                            let origin = bounds.origin
                                + ui::point(inset + (width + gap) * visual_pos, inset);
                            let pill = ui::Bounds::new(origin, ui::size(width, px(m.item_height)));
                            let radius = px(m.radius - SWITCH_PADDING);
                            let shadows: Vec<_> =
                                crate::theme_shadow(mode, "--affine-button-shadow");
                            window.with_element_opacity(Some(opacity), |window| {
                                window.paint_drop_shadows(pill, radius.into(), &shadows);
                                window.paint_quad(ui::quad(
                                    pill,
                                    radius,
                                    active,
                                    0.0,
                                    ui::transparent_black(),
                                    ui::BorderStyle::Solid,
                                ));
                            });
                        },
                    )
                    .absolute()
                    .inset_0(),
                );
            }
        }
        group
            .flex()
            .flex_shrink(0.0)
            .h(px(m.item_height + 2.0 * SWITCH_PADDING))
            .px(px(SWITCH_PADDING))
            .gap(px(m.gap))
            .rounded(px(m.radius))
            .bg(track)
            .children(self.items.into_iter().map(|item| {
                let focus_ring = keyboard
                    && item
                        .focus
                        .as_ref()
                        .is_some_and(|stop| stop.handle.is_focused(window));
                let mut pill = div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h(px(m.item_height))
                    .items_center()
                    .justify_center()
                    .px(px(8.0))
                    .rounded(px(m.radius - SWITCH_PADDING))
                    .text_size(px(12.0))
                    .font_weight(m.weight)
                    .whitespace_nowrap()
                    .child(item.label);
                if let Some(family) = item.font_family {
                    pill = pill.font_family(family);
                }
                if item.focus.is_some() {
                    pill = pill.border_1().border_color(if focus_ring {
                        accent
                    } else {
                        ui::transparent_black()
                    });
                }
                let pill = if item.selected {
                    let pill = pill.text_color(text_selected);
                    if sliding {
                        pill
                    } else {
                        pill.bg(active)
                            .shadow(crate::theme_shadow(mode, "--affine-button-shadow"))
                    }
                } else if item.activate.is_some() {
                    pill.text_color(text)
                        .group_hover(SWITCH_GROUP, move |style| style.bg(hover))
                } else {
                    pill.text_color(text)
                };
                let key_stop = item.focus.clone();
                let mut option = div()
                    .id(item.id)
                    .snapshot(item.snap, parent.clone())
                    .group(SWITCH_GROUP)
                    .relative()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .child(pill);
                if let Some(stop) = item.focus {
                    let down_focus = stop.handle.clone();
                    option = option
                        .track_focus(&stop.handle)
                        .snapshot_focused(stop.handle.is_focused(window))
                        .on_mouse_down(MouseButton::Left, move |_, window, app| {
                            window.focus(&down_focus, app);
                        })
                        .child(stop.probe());
                }
                let selected = item.selected;
                match item.activate {
                    Some(activate) => {
                        let click_activate = activate.clone();
                        option
                            .cursor_pointer()
                            .on_click(move |_, _, app| {
                                if !selected {
                                    click_activate(app);
                                }
                            })
                            .on_key_down(move |event, window, app| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space")
                                    && !event.keystroke.modifiers.modified()
                                {
                                    if let Some(stop) = &key_stop {
                                        stop.reveal(window);
                                    }
                                    if !selected {
                                        activate(app);
                                    }
                                    window.prevent_default();
                                    app.stop_propagation();
                                }
                            })
                    }
                    None => option.cursor(ui::CursorStyle::Arrow).opacity(0.6),
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use std::{rc::Rc, time::Duration};

    use ui::{
        AppContext, Application, Bounds, Context, Direction, HeadlessPlatform, IntoElement,
        ParentElement, Render, Styled, Window, WindowBounds, WindowOptions, div, point, px, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState, MotionPolicy, register_desktop_fonts, set_desktop_motion_policy,
        workbench::DesktopShellView,
    };

    use super::{SETTINGS_SWITCH, SWITCH_PADDING, SwitchGroup, SwitchItem};

    struct RadioHost {
        shell: ui::Entity<DesktopShellView>,
        selected: usize,
    }

    impl Render for RadioHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let noop: Rc<dyn Fn(&mut ui::App)> = Rc::new(|_| {});
            let item = |idx: usize, id: &'static str, snap: ui::SnapshotId, label: &'static str| {
                SwitchItem {
                    id,
                    snap,
                    label,
                    font_family: None,
                    selected: self.selected == idx,
                    focus: None,
                    activate: Some(noop.clone()),
                }
            };
            div()
                .size_full()
                .p(px(16.0))
                .child(ui::ViewElement::new(SwitchGroup {
                    shell: self.shell.clone(),
                    metrics: SETTINGS_SWITCH,
                    parent: None,
                    items: vec![
                        item(0, "radio-system", ui::snap_id!("radio.system"), "System"),
                        item(1, "radio-light", ui::snap_id!("radio.light"), "Light"),
                        item(2, "radio-dark", ui::snap_id!("radio.dark"), "Dark"),
                    ],
                }))
        }
    }

    #[test]
    fn radio_group_slider_mirrors_motion_in_rtl() {
        let mut mid_rel_x = Vec::new();
        for (name, direction) in [("ltr", Direction::Ltr), ("rtl", Direction::Rtl)] {
            let platform = HeadlessPlatform::new(300, 80, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let (win, view) = app.update(|cx| {
                register_desktop_fonts(cx).expect("desktop fonts");
                set_desktop_motion_policy(cx, MotionPolicy::LIVE);
                let win = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(300.0), px(80.0)),
                            ))),
                            ..Default::default()
                        },
                        |window, cx| {
                            window.set_root_layout_direction(direction);
                            let shell = cx.new(|cx| {
                                DesktopShellView::new(
                                    DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02"),
                                    cx,
                                )
                            });
                            cx.new(|_| RadioHost { shell, selected: 0 })
                        },
                    )
                    .expect("open window");
                let view = win.entity(cx).expect("view entity");
                (win, view)
            });
            let hw = platform.windows().into_iter().next().expect("window");
            platform.run_until_parked();
            hw.request_frame();
            platform.run_until_parked();

            let (sys_x, sys_y, dark_x, track_left, track_right, track_width) = app.update(|cx| {
                win.update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    let sys = snap.elements["radio.system"].bounds;
                    let dark = snap.elements["radio.dark"].bounds;
                    let left = sys.x.min(dark.x) - SWITCH_PADDING;
                    let right = (sys.x + sys.width).max(dark.x + dark.width) + SWITCH_PADDING;
                    (sys.x, sys.y, dark.x, left, right, right - left)
                })
                .expect("bounds")
            });

            app.update(|cx| {
                view.update(cx, |host, cx| {
                    host.selected = 2;
                    cx.notify();
                });
            });
            hw.request_frame();
            platform.run_until_parked();

            platform.advance_clock(Duration::from_millis(60));
            hw.request_frame();
            platform.run_until_parked();

            let (pill_x, rel_center) = app.update(|cx| {
                win.update(cx, |_, window, _| {
                    let scale = window.scale_factor();
                    let tokens = crate::theme_tokens_for(ThemeMode::Light);
                    let active_color = crate::theme_color(
                        tokens,
                        "--affine-v2-switch-buttonBackground-active",
                        tokens.text_primary,
                    );
                    let pill = window
                        .rendered_scene()
                        .quads
                        .iter()
                        .find(|q| {
                            let x = q.bounds.origin.x.0 / scale;
                            let y = q.bounds.origin.y.0 / scale;
                            let h = q.bounds.size.height.0 / scale;
                            q.background == active_color.into()
                                && (h - SETTINGS_SWITCH.item_height).abs() <= 0.5
                                && (y - sys_y).abs() <= 4.0
                                && x >= track_left - 1.0
                                && x <= track_right + 1.0
                        })
                        .unwrap_or_else(|| panic!("{name}: missing sliding RadioGroup pill quad"));
                    let x = pill.bounds.origin.x.0 / scale;
                    let w = pill.bounds.size.width.0 / scale;
                    (x, (x - track_left) + w * 0.5)
                })
                .expect("measure")
            });

            if direction.is_rtl() {
                assert!(
                    pill_x < sys_x - 1.0 && pill_x > dark_x + 1.0,
                    "{name}: RTL slider must move left from system ({sys_x}) toward dark ({dark_x}), got {pill_x}",
                );
            } else {
                assert!(
                    pill_x > sys_x + 1.0 && pill_x < dark_x - 1.0,
                    "{name}: LTR slider must move right from system ({sys_x}) toward dark ({dark_x}), got {pill_x}",
                );
            }
            mid_rel_x.push((rel_center, track_width));
        }
        let (ltr_center, track_w) = mid_rel_x[0];
        let (rtl_center, _) = mid_rel_x[1];
        assert!(
            (ltr_center + rtl_center - track_w).abs() <= 1.0,
            "RadioGroup midpoint must mirror across track width {track_w}: ltr={ltr_center}, rtl={rtl_center}",
        );
    }
}
