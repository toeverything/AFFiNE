//! Shared settings navigation, scroll viewport, and form controls.

use std::{cell::Cell, rc::Rc};

use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    App, Div, ElementId, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, RenderOnce, SharedString, Stateful, StatefulInteractiveElement,
    Styled, WeakEntity, Window, div, px, svg,
};

use super::{MODAL_ID, Page, SIDEBAR_WIDTH};
use crate::{
    DesktopAppState, DesktopFlexExt, DesktopPalette, doc_store::PageWidth,
    workbench::DesktopShellView,
};

#[derive(Clone)]
pub(super) struct ScrollRegion {
    axis: Rc<Cell<ScrollAxis>>,
    viewport: Rc<Cell<ui::Bounds<ui::Pixels>>>,
    pending_reveal: Rc<Cell<Option<(f32, f32)>>>,
}

impl ScrollRegion {
    pub(super) fn use_state(state_id: &'static str, window: &mut Window, app: &mut App) -> Self {
        window
            .use_keyed_state(state_id, app, |_, _| Self {
                axis: Rc::new(Cell::new(ScrollAxis::default())),
                viewport: Rc::new(Cell::new(ui::Bounds::default())),
                pending_reveal: Rc::new(Cell::new(None)),
            })
            .read(app)
            .clone()
    }

    pub(super) fn offset(&self) -> f32 {
        self.axis.get().offset
    }

    pub(super) fn reset(&self) {
        self.axis.set(ScrollAxis::default());
        self.pending_reveal.set(None);
    }

    pub(super) fn reveal_on_layout(&self, top: f32, height: f32) {
        self.pending_reveal.set(Some((top, height)));
    }

    pub(super) fn reveal_end(&self) {
        let max = self.axis.get().max;
        self.axis.set(ScrollAxis::new(max, max));
    }

    pub(super) fn reveal(&self, top: f32, height: f32) {
        let axis = self.axis.get();
        let viewport = f32::from(self.viewport.get().size.height);
        let offset = if top < axis.offset {
            top
        } else {
            axis.offset.max(top + height - viewport)
        };
        self.axis.set(ScrollAxis::new(offset, axis.max));
    }
}

pub(super) fn scroll_area(id: &'static str, region: &ScrollRegion, body: Div) -> Stateful<Div> {
    let axis = region.axis.clone();
    div()
        .id(id)
        .snapshot(id, Some(MODAL_ID))
        .flex()
        .flex_col()
        .min_h_0()
        .overflow_hidden()
        .on_scroll(move |event, window, app| {
            let mut scroll = axis.get();
            let (_, dy) = wheel_delta(event, 0.0);
            if scroll.apply(dy) {
                axis.set(scroll);
                window.refresh();
            }
            app.stop_propagation();
        })
        .child(ScrollBody {
            body: body.into_any_element(),
            region: region.clone(),
        })
}

struct ScrollBody {
    body: ui::AnyElement,
    region: ScrollRegion,
}

impl ui::Element for ScrollBody {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        window: &mut Window,
        app: &mut App,
    ) -> (ui::LayoutId, ()) {
        (self.body.request_layout(window, app), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        bounds: ui::Bounds<ui::Pixels>,
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        let viewport = window.content_mask().bounds;
        let max = f32::from(bounds.size.height - viewport.size.height);
        self.region
            .axis
            .set(ScrollAxis::new(self.region.axis.get().offset, max));
        self.region.viewport.set(viewport);
        if let Some((top, height)) = self.region.pending_reveal.take() {
            self.region.reveal(top, height);
        }
        let offset = self.region.axis.get().offset;
        window.with_element_offset(ui::point(px(0.0), px(-offset)), |window| {
            self.body.prepaint(window, app);
        });
    }

    fn paint(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        _: ui::Bounds<ui::Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        self.body.paint(window, app);
    }
}

#[derive(Clone)]
pub(super) struct FocusStop {
    pub(super) handle: FocusHandle,
    pub(super) bounds: Rc<Cell<ui::Bounds<ui::Pixels>>>,
    scroll: Option<ScrollRegion>,
}

impl FocusStop {
    pub(super) fn probe(&self) -> impl IntoElement + use<> {
        let bounds = self.bounds.clone();
        ui::canvas(move |area, _, _| bounds.set(area), |_, (), _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full()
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

#[derive(Default)]
pub(super) struct FocusStops {
    stops: Vec<FocusStop>,
    scroll: Option<ScrollRegion>,
}

impl FocusStops {
    pub(super) fn set_scroll(&mut self, scroll: Option<ScrollRegion>) {
        self.scroll = scroll;
    }

    pub(super) fn step(&self, backward: bool, window: &mut Window, app: &mut App) -> bool {
        if self.stops.is_empty() {
            return false;
        }
        let current = self
            .stops
            .iter()
            .position(|stop| stop.handle.is_focused(window));
        let next = if backward {
            current.map_or(self.stops.len() - 1, |i| {
                if i == 0 { self.stops.len() - 1 } else { i - 1 }
            })
        } else {
            current.map_or(0, |i| (i + 1) % self.stops.len())
        };
        self.stops[next].reveal(window);
        window.focus(&self.stops[next].handle, app);
        window.refresh();
        true
    }
}

pub(super) fn focus_stop_named(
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
    stops.stops.push(stop.clone());
    stop
}

pub(super) fn focus_stop(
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
    stops.stops.push(stop.clone());
    stop
}

pub(super) fn navigation(
    page: Page,
    selection: &Entity<Page>,
    is_cloud: bool,
    (palette, mode): (DesktopPalette, ui_tokens::ThemeMode),
    t: &super::i18n::SettingsStrings,
    nav_scroll: Option<&ScrollRegion>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> impl IntoElement + use<> {
    let compact = nav_scroll.is_none();
    let tokens = crate::theme_tokens_for(mode);
    let icon_color = crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.text_primary);
    let mut item = |tab: Page| {
        let stop = focus_stop(tab.id(), stops, window, app);
        let click_focus = stop.handle.clone();
        let key_stop = stop.clone();
        let selection_click = selection.clone();
        let selection_key = selection.clone();
        let accent = palette.accent;
        let button = button(tab.id())
            .snapshot_text(tab.nav_label(t))
            .relative()
            .track_focus(&stop.handle)
            .snapshot_focused(stop.handle.is_focused(window))
            .border_1()
            .border_color(ui::transparent_black())
            .focus_visible(move |style| style.border_color(accent))
            .bg(if page == tab {
                palette.hover_color
            } else {
                ui::transparent_black()
            })
            .hover(move |style| style.bg(palette.hover_color))
            .px(px(if compact { 5.0 } else { 7.0 }))
            .h(px(30.0))
            .flex_shrink(0.0)
            .text_size(px(if compact { 13.0 } else { 14.0 }))
            .gap(px(10.0))
            .on_mouse_down(MouseButton::Left, move |_, window, app| {
                window.focus(&click_focus, app);
            })
            .on_click(move |_, _, app| {
                selection_click.update(app, |selection, cx| {
                    if *selection != tab {
                        *selection = tab;
                        cx.notify();
                    }
                });
            })
            .on_key_down(move |event, window, app| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && !event.keystroke.modifiers.modified()
                {
                    key_stop.reveal(window);
                    selection_key.update(app, |selection, cx| {
                        if *selection != tab {
                            *selection = tab;
                            cx.notify();
                        }
                    });
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
            .child(stop.probe());
        (if compact {
            button
        } else {
            let icon = tab.icon();
            button.child(
                svg()
                    .data(icon.svg.as_bytes())
                    .size(px(16.0))
                    .text_color(icon_color),
            )
        })
        .child(tab.nav_label(t))
    };
    let title = div()
        .px(px(8.0))
        .text_size(px(18.0))
        .line_height(px(26.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(t.settings);
    let nav = div()
        .flex()
        .flex_col()
        .flex_shrink(0.0)
        .bg(palette.bg_surface)
        .p(px(12.0));
    if let Some(nav_scroll) = nav_scroll {
        let mut group = |label, tabs: &[Page]| {
            div()
                .flex()
                .flex_col()
                .flex_shrink(0.0)
                .gap(px(4.0))
                .child(
                    div()
                        .px(px(8.0))
                        .text_size(px(14.0))
                        .line_height(px(22.0))
                        .text_color(palette.text_secondary)
                        .child(label),
                )
                .children(tabs.iter().copied().map(&mut item))
        };
        let general = group(t.general_group, &Page::GENERAL);
        let workspace_tabs: &[Page] = if is_cloud {
            &Page::WORKSPACE_CLOUD
        } else {
            &Page::WORKSPACE
        };
        let workspace = group(t.workspace_group, workspace_tabs);
        let about = item(Page::About);
        let body = nav
            .min_h(ui::relative(1.0))
            .pt(px(18.0))
            .gap(px(16.0))
            .child(title)
            .child(general)
            .child(workspace)
            .child(div().flex_1())
            .child(about);
        scroll_area("desktop.settings.navigation", nav_scroll, body)
            .w(px(SIDEBAR_WIDTH))
            .flex_shrink(0.0)
            .into_any_element()
    } else {
        let all_tabs: &[Page] = if is_cloud {
            &Page::ALL_CLOUD
        } else {
            &Page::ALL
        };
        nav.gap(px(6.0))
            .child(title)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(4.0))
                    .children(all_tabs.iter().copied().map(&mut item)),
            )
            .into_any_element()
    }
}

pub(super) fn button(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .snapshot(id, Some(MODAL_ID))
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
    C: IntoIterator<Item = (&'static str, &'static str, T)>,
    F: Fn(&mut DesktopAppState, T) + Copy + 'static,
{
    let items = choices
        .into_iter()
        .map(|(id, label, value)| {
            let focus = focus_stop(id, stops, window, app);
            let shell: WeakEntity<DesktopShellView> = shell.downgrade();
            SwitchItem {
                id,
                label,
                selected: selected == value,
                focus: Some(focus),
                activate: Some(Rc::new(move |app| {
                    let _ = shell.update(app, |view, cx| {
                        let before = (view.state.default_doc_mode, view.state.theme_preference);
                        let before_full_width = view.state.full_width_layout();
                        let before_font = view.state.editor_font;
                        apply(&mut view.state, value);
                        view.save_preferences(before);
                        view.save_full_width_preference(before_full_width);
                        view.save_editor_font_preference(before_font);
                        cx.notify();
                    });
                })),
            }
        })
        .collect();
    ui::ViewElement::new(SwitchGroup {
        shell: shell.clone(),
        metrics: SETTINGS_SWITCH,
        parent: Some(MODAL_ID),
        items,
    })
}

/// Renders the document `Page width` property as the Web `PropertyRadioGroup`.
pub(crate) fn page_width_picker(
    shell: &Entity<DesktopShellView>,
    doc_id: &str,
    workspace: &str,
    ids: ([&'static str; 2], Option<&'static str>),
    full_width: bool,
    writable: bool,
    _palette: DesktopPalette,
) -> impl IntoElement + use<> {
    let ([standard, full], parent) = ids;
    let items = [
        (standard, "Standard", PageWidth::Standard),
        (full, "Full width", PageWidth::Full),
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
            label,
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

pub(super) fn description_text(text: &'static str, palette: DesktopPalette) -> Div {
    div()
        .text_size(px(12.0))
        .line_height(px(20.0))
        .text_color(palette.text_secondary)
        .child(text)
}

pub(super) fn section(
    title: Option<&'static str>,
    rows: impl IntoIterator<Item = Div>,
    palette: DesktopPalette,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .border_t_1()
        .border_color(palette.border)
        .pt(px(20.0))
        .children(title.map(|title| {
            div()
                .text_size(px(14.0))
                .line_height(px(22.0))
                .text_color(palette.text_secondary)
                .font_weight(FontWeight::MEDIUM)
                .child(title)
        }))
        .children(rows)
}

pub(super) fn value_row(
    label: &'static str,
    value: impl Into<ui::SharedString>,
    palette: DesktopPalette,
) -> Div {
    let mut value = div()
        .min_w_0()
        .text_color(palette.text_secondary)
        .child(value.into());
    value.style().max_size.width = Some(ui::relative(1.0).into());
    div()
        .flex()
        .flex_wrap()
        .justify_between()
        .items_start()
        .gap(px(8.0))
        .child(div().font_weight(FontWeight::MEDIUM).child(label))
        .child(value)
}

pub(super) fn control_row(
    label: &'static str,
    description: &'static str,
    control: impl IntoElement,
    stacked: bool,
    palette: DesktopPalette,
) -> Div {
    let row = div().flex().gap(px(8.0));
    (if stacked {
        row.flex_col().items_start()
    } else {
        row.items_start().justify_between()
    })
    .child(
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(4.0))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
            .child(description_text(description, palette)),
    )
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
    label: &'static str,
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
    parent: Option<&'static str>,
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
                if item.focus.is_some() {
                    pill = pill.border_1().border_color(if focus_ring {
                        accent
                    } else {
                        ui::transparent_black()
                    });
                }
                let pill = if item.selected {
                    pill.bg(active)
                        .shadow(crate::theme_shadow(mode, "--affine-button-shadow"))
                        .text_color(text_selected)
                } else if item.activate.is_some() {
                    pill.text_color(text)
                        .group_hover(SWITCH_GROUP, move |style| style.bg(hover))
                } else {
                    pill.text_color(text)
                };
                let key_stop = item.focus.clone();
                let mut option = div()
                    .id(item.id)
                    .snapshot(item.id, parent)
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
