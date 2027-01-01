//! Screen-space Edgeless authoring toolbar (`0.27.5` `64px` single-row shell),
//! secondary subpanels, and zoom controls.

pub(super) mod creation_panel;
mod layout;
mod menus;
pub(super) mod mindmap_menu;
mod motion;
mod presets;
mod sections;
mod senior_art;
mod tooltip;
mod zoom_bar;
mod zoom_ruler;

use blocksuite_playground_doc::read::MindmapStyle;
use ui::{AnyElement, Context, Direction, MouseButton, Window, canvas, div, prelude::*, px};
use ui_tokens::icons;

pub(super) use super::BRUSH_LINE_WIDTHS;
pub(super) use super::brush_panel::BrushPanelMotion;
pub(super) use super::{
    EDGELESS_VIEWPORT_ID, EdgelessDefaults, EdgelessRegionToolSpec, HIGHLIGHTER_LINE_WIDTHS,
    ZOOM_BAR_MARGIN, ZOOM_BAR_PAD, ZOOM_BAR_RADIUS, ZOOM_BTN_HEIGHT, ZOOM_BTN_RADIUS, brush_panel,
    pen_swatch_color,
};
pub(super) use crate::block_flow::FlowRect;
use crate::i18n::Locale;
pub(super) use crate::overlays::{
    EaseOut, HoverController, OVERLAY_MOTION_MS, Placement, Presence, TOOLTIP_OFFSET, place_popover,
};
pub(super) use crate::theme::{FONT_SANS, IconPaint, Palette, PlaygroundTheme};

pub(super) use layout::{BAR_INNER_INSET, BAR_PAD, BAR_RADIUS, BTN_GAP, BTN_RADIUS, BTN_SIZE};
use layout::{
    DIVIDER_WIDTH, QUICK_TOOL_SIZE, TOOLBAR_BOTTOM_MARGIN, TOOLBAR_RADIUS, ToolbarLayout,
    secondary_panel_bottom,
};
pub use layout::{
    dismiss_edgeless_toolbar_menus, edgeless_bottom_bar_bounds,
    edgeless_bottom_bar_bounds_with_extra_quick,
};
pub(crate) use motion::EdgelessChromeMotionState;
use motion::chrome_motion_for_view;
use presets::TooltipOwner;
pub(crate) use presets::{BRUSH_TOOL_SWATCH_SPECS, ChromeHoverTarget};
pub(crate) use tooltip::bind_chrome_button;
use tooltip::{chrome_tooltip_element, chrome_viewport_probe};
pub use zoom_bar::build_zoom_controls;
pub use zoom_ruler::build_mobile_zoom_ruler;

/// Shape variant selectable in the Edgeless Shape tool subpanel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ShapePreset {
    #[default]
    Rect,
    Ellipse,
    Diamond,
    Triangle,
    RoundedRect,
}

impl ShapePreset {
    fn scribbled_icon(self) -> &'static ui_tokens::icons::IconDef {
        match self {
            Self::Rect => &icons::SCRIBBLED_SQUARE,
            Self::Ellipse => &icons::SCRIBBLED_ELLIPSE,
            Self::Diamond => &icons::SCRIBBLED_DIAMOND,
            Self::Triangle => &icons::SCRIBBLED_TRIANGLE,
            Self::RoundedRect => &icons::SCRIBBLED_ROUNDED_RECTANGLE,
        }
    }

    pub const ALL: [Self; 5] = [
        Self::Rect,
        Self::Ellipse,
        Self::Diamond,
        Self::Triangle,
        Self::RoundedRect,
    ];

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|&p| p == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let i = Self::ALL.iter().position(|&p| p == self).unwrap_or(0);
        Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    pub fn as_spec_str(self) -> &'static str {
        match self {
            Self::Rect => "rect",
            Self::Ellipse => "ellipse",
            Self::Diamond => "diamond",
            Self::Triangle => "triangle",
            Self::RoundedRect => "rounded",
        }
    }
}

/// Host callbacks required by the Edgeless creation toolbar.
pub trait EdgelessToolbarHost: 'static + Sized {
    fn edgeless_present_icon() -> &'static [u8];
    fn edgeless_active_tool(&self) -> EdgelessTool;
    fn edgeless_active_shape_type(&self) -> ShapePreset;
    /// Style the mind map tool starts with.
    fn edgeless_mindmap_style(&self) -> MindmapStyle;
    fn edgeless_toggle_shape_picker(&mut self, window: &mut Window, cx: &mut Context<Self>);
    fn edgeless_select_tool(
        &mut self,
        tool: EdgelessTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    fn edgeless_record_creation_props(
        &mut self,
        key: super::EdgelessPropsKey,
        patch: serde_json::Value,
        cx: &mut Context<Self>,
    );
    fn edgeless_set_brush_color(
        &mut self,
        highlighter: bool,
        color: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    fn edgeless_set_brush_width(
        &mut self,
        highlighter: bool,
        width: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
}

/// Active tool selected in `chrome.edgeless_toolbar`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EdgelessTool {
    #[default]
    Select,
    Hand,
    Note,
    Shape(ShapePreset),
    Connector,
    Brush,
    Highlighter,
    Eraser,
    Text,
    Frame,
    /// Places a mind map of this style at the next canvas press.
    Mindmap(MindmapStyle),
    /// Opens the linked document picker. It never stays the active tool.
    Link,
    Present,
    /// Host-contributed region-selection tool identified by its stable `"contrib.*"` ID.
    CustomRegion(&'static str),
}

impl std::hash::Hash for EdgelessTool {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::Shape(preset) => std::mem::discriminant(preset).hash(state),
            Self::Mindmap(style) => (*style as u8).hash(state),
            Self::CustomRegion(id) => id.hash(state),
            _ => {}
        }
    }
}

impl EdgelessTool {
    pub fn is_shape(self) -> bool {
        matches!(self, Self::Shape(_))
    }

    /// Whether `self` lights the toolbar button of `button`. Shape and mind map buttons stay lit
    /// for every preset.
    fn lights(self, button: Self) -> bool {
        match (self, button) {
            (Self::Shape(_), Self::Shape(_))
            | (Self::Mindmap(_), Self::Mindmap(_))
            | (Self::Highlighter, Self::Brush) => true,
            (a, b) => a == b,
        }
    }
}

/// Animated visual state of the Edgeless Shape tool subpanel (`chrome.edgeless_toolbar.shape_picker`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapePickerVisualState {
    pub active_shape: ShapePreset,
    /// Closed-form ease-out progress (`0.0` hidden ..= `1.0` fully open).
    pub progress: f32,
    /// `true` while opening or open (interactive from Frame 1); `false` while closing.
    pub interactive: bool,
}

pub(super) const TOOL_COUNT: usize = 12;

const SHAPE_PICKER_VARIANTS: [(&str, &str, &str, ShapePreset); 5] = [
    ("shape-rect", "rect", icons::SQUARE.name, ShapePreset::Rect),
    (
        "shape-ellipse",
        "ellipse",
        icons::ELLIPSE.name,
        ShapePreset::Ellipse,
    ),
    (
        "shape-diamond",
        "diamond",
        icons::DIAMOND.name,
        ShapePreset::Diamond,
    ),
    (
        "shape-triangle",
        "triangle",
        icons::TRIANGLE.name,
        ShapePreset::Triangle,
    ),
    (
        "shape-rounded-rect",
        "rounded_rect",
        icons::ROUNDED_RECTANGLE.name,
        ShapePreset::RoundedRect,
    ),
];

pub(super) fn active_pill_opacity(theme: PlaygroundTheme) -> f32 {
    if theme == PlaygroundTheme::Dark {
        0.22
    } else {
        0.14
    }
}

/// Bottom screen-space creation toolbar (`chrome.edgeless_toolbar`), 1:1 with JS `0.27.5`:
/// `64px` high, `radius=16`, `1px` border, `quick-tools` (`36×36`), `full-divider` (`24px`),
/// and 4 skeuomorphic `senior-tools` (`Note`, `Pen+Eraser`, `Shape`, `Mindmap`).
#[allow(clippy::too_many_arguments)]
pub fn build_edgeless_toolbar<V: EdgelessToolbarHost>(
    tool: EdgelessTool,
    shape_picker_state: Option<ShapePickerVisualState>,
    brush_style: (&str, f64),
    defaults: &EdgelessDefaults,
    region_tools: &[super::EdgelessRegionToolSpec],
    viewport_width: f32,
    viewport_height: f32,
    touch_mode: bool,
    direction: Direction,
    safe_start: f32,
    safe_bottom: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    cx: &mut Context<V>,
) -> AnyElement {
    let layout = ToolbarLayout::for_viewport_with_extra_quick(viewport_width, region_tools.len());
    let motion = chrome_motion_for_view(cx);
    let shape_picker_open = shape_picker_state.as_ref().is_some_and(|s| s.interactive);
    motion.update(cx, |s, cx| {
        s.sync_region_tools(region_tools);
        s.chrome.sync_layout(&layout);
        s.sync_toolbar_state(tool, shape_picker_open, cx);
    });

    let (last_default_tool, scroll_senior_index, quick_more_open, frame_menu_open) = {
        let st = motion.read(cx);
        (
            st.chrome.last_default_tool,
            st.chrome.scroll_senior_index,
            st.chrome.quick_more_open,
            st.chrome.frame_menu_open,
        )
    };

    let shadows = theme.shadows("--affine-toolbar-shadow");
    let menu_shadows = {
        let s = theme.shadows("--affine-menu-shadow");
        if s.is_empty() { shadows.clone() } else { s }
    };
    let bar_bottom = TOOLBAR_BOTTOM_MARGIN + safe_bottom.max(0.0);

    let quick_row = sections::build_quick_row(
        tool,
        last_default_tool,
        quick_more_open,
        frame_menu_open,
        defaults,
        region_tools,
        &layout,
        &motion,
        palette,
        theme,
        cx,
    );

    let divider = div()
        .flex_none()
        .mx(px(layout.divider_space))
        .w(px(DIVIDER_WIDTH))
        .h(px(36.0))
        .flex()
        .items_center()
        .justify_center()
        .child(div().w(px(1.0)).h(px(36.0)).bg(palette.border));

    let senior_row = sections::build_senior_row(
        tool,
        scroll_senior_index,
        shape_picker_state,
        brush_style,
        defaults,
        &layout,
        &motion,
        palette,
        theme,
        cx,
    );

    let mut bar = div()
        .absolute()
        .left(px(layout.left))
        .bottom(px(bar_bottom))
        .w(px(layout.width))
        .h(px(layout.height))
        .px(px(layout.padding_x))
        .rounded(px(TOOLBAR_RADIUS))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .cursor_default()
        .flex()
        .items_center()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(
            ui::snap_id!("chrome.edgeless_toolbar"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        )
        .child(quick_row)
        .child(divider)
        .child(senior_row);

    if !shadows.is_empty() {
        bar = bar.shadow(shadows.clone().into());
    }

    let target_bottom = secondary_panel_bottom(
        &layout,
        viewport_width,
        touch_mode,
        safe_start,
        safe_bottom,
        direction,
    );

    let (brush_motion, brush_is_hl) = {
        let now_instant = cx.background_executor().now();
        let reduce_motion = cx.reduce_motion();
        let st = motion.read(cx);
        let now_ms = st.peek_now_ms(now_instant);
        let hl = tool == EdgelessTool::Highlighter
            || (!matches!(tool, EdgelessTool::Brush | EdgelessTool::Highlighter)
                && st
                    .brush_panel_motion(now_ms, reduce_motion)
                    .is_some_and(|m| m.highlighter_blend >= 0.5));
        (st.brush_panel_motion(now_ms, reduce_motion), hl)
    };

    let suppress_tool_subpanels = quick_more_open || frame_menu_open;

    let brush_sub = brush_motion
        .filter(|_| {
            !suppress_tool_subpanels
                && !matches!(
                    tool,
                    EdgelessTool::Shape(_) | EdgelessTool::Connector | EdgelessTool::Mindmap(_)
                )
        })
        .map(|bm| {
            let (active_color, active_width) = brush_style;
            brush_panel::build_brush_panel(
                brush_is_hl,
                active_color,
                active_width,
                viewport_width,
                target_bottom,
                bm,
                &motion,
                palette,
                theme,
                menu_shadows.clone(),
                locale,
                cx,
            )
        });

    let mindmap_sub = (!suppress_tool_subpanels)
        .then(|| match tool {
            EdgelessTool::Mindmap(style) => Some(mindmap_menu::build_mindmap_menu(
                style,
                tool,
                viewport_width,
                target_bottom,
                palette,
                menu_shadows.clone(),
                locale,
                cx,
            )),
            _ => None,
        })
        .flatten();

    let shape_sub = (!suppress_tool_subpanels)
        .then_some(shape_picker_state)
        .flatten()
        .map(|picker| {
            const SLIDE_OFFSET_PX: f32 = 12.0;
            let clamped = picker.progress.clamp(0.0, 1.0);
            let opacity = if picker.interactive {
                clamped.max(0.01)
            } else {
                clamped
            };
            let bottom = (target_bottom - (1.0 - clamped) * SLIDE_OFFSET_PX).round();
            let mut sub = creation_panel::panel(
                "edgeless-shape-picker",
                ui::snap_id!("chrome.edgeless_toolbar.shape_picker"),
                461.0,
                viewport_width,
                bottom,
                palette,
            )
            .opacity(opacity);
            if !menu_shadows.is_empty() {
                sub = sub.shadow(menu_shadows.clone().into());
            }
            if picker.interactive {
                sub = sub.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            }
            let shape = defaults.shape(picker.active_shape);
            let scribbled = shape.shape_style == super::defaults::ShapeStyle::Scribbled;
            for (idx, (el_id, snap_suffix, icon_name, shape_kind)) in
                SHAPE_PICKER_VARIANTS.into_iter().enumerate()
            {
                let active = picker.active_shape == shape_kind;
                let icon_color = if active { palette.brand } else { palette.icon };
                let icon = IconPaint::named(if scribbled {
                    shape_kind.scribbled_icon().name
                } else {
                    icon_name
                });
                let mut btn = div()
                    .id(el_id)
                    .w(px(BTN_SIZE))
                    .h(px(BTN_SIZE))
                    .rounded(px(BTN_RADIUS))
                    .flex()
                    .items_center()
                    .justify_center()
                    .snapshot(
                        ui::snap_id!("chrome.edgeless_toolbar.shape.{snap_suffix}"),
                        Some(ui::snap_id!("chrome.edgeless_toolbar.shape_picker")),
                    )
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, cx| {
                                icon.paint(bounds, icon_color, window, cx);
                            },
                        )
                        .w(px(20.0))
                        .h(px(20.0)),
                    );
                if active {
                    btn = btn.bg(palette.brand.opacity(active_pill_opacity(theme)));
                }
                if picker.interactive {
                    let target = ChromeHoverTarget::Shape(idx);
                    let m_down = motion.clone();
                    btn = bind_chrome_button(btn, target, &motion, cx, active, palette, theme)
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                m_down.update(cx, |s, cx| s.on_mouse_down(target, cx));
                                this.edgeless_select_tool(
                                    EdgelessTool::Shape(shape_kind),
                                    window,
                                    cx,
                                );
                            }),
                        );
                }
                sub = sub.child(btn);
            }
            creation_panel::shape_colors(
                sub,
                picker.active_shape,
                shape,
                picker.interactive,
                palette,
                theme,
                cx,
            )
        });

    let connector_sub = (!suppress_tool_subpanels && tool == EdgelessTool::Connector).then(|| {
        creation_panel::connector_panel(
            &defaults.connector,
            viewport_width,
            target_bottom,
            palette,
            theme,
            menu_shadows.clone(),
            locale,
            cx,
        )
    });

    let frame_menu_sub = (frame_menu_open && !quick_more_open).then(|| {
        menus::build_frame_menu(
            tool,
            viewport_width,
            viewport_height,
            target_bottom,
            bar_bottom + layout.height,
            &motion,
            palette,
            menu_shadows.clone(),
            locale,
            cx,
        )
    });

    let quick_more_sub = quick_more_open.then(|| {
        menus::build_quick_more_menu(
            tool,
            defaults,
            region_tools,
            &layout,
            viewport_width,
            viewport_height,
            target_bottom,
            &motion,
            palette,
            menu_shadows,
            locale,
            cx,
        )
    });

    let fallback_anchor = FlowRect::new(
        layout.left + layout.padding_x,
        (viewport_height - bar_bottom - layout.height).max(8.0),
        QUICK_TOOL_SIZE,
        QUICK_TOOL_SIZE,
    );
    let toolbar_tooltip = chrome_tooltip_element(
        motion.clone(),
        TooltipOwner::Toolbar,
        *palette,
        theme,
        viewport_width,
        fallback_anchor,
        locale,
    );

    div()
        .absolute()
        .inset_0()
        .child(chrome_viewport_probe(&motion))
        .children(brush_sub)
        .children(connector_sub)
        .children(shape_sub)
        .children(mindmap_sub)
        .children(frame_menu_sub)
        .children(quick_more_sub)
        .child(bar)
        .child(toolbar_tooltip)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ui::{
        Application, HeadlessPlatform, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
        Render, point,
    };

    use super::*;

    struct ToolbarView {
        theme: PlaygroundTheme,
        tool: EdgelessTool,
        apply_select: bool,
    }

    impl EdgelessToolbarHost for ToolbarView {
        fn edgeless_present_icon() -> &'static [u8] {
            icons::FRAME.svg.as_bytes()
        }

        fn edgeless_active_tool(&self) -> EdgelessTool {
            self.tool
        }

        fn edgeless_active_shape_type(&self) -> ShapePreset {
            ShapePreset::Rect
        }

        fn edgeless_mindmap_style(&self) -> MindmapStyle {
            MindmapStyle::One
        }

        fn edgeless_toggle_shape_picker(&mut self, _: &mut Window, _: &mut Context<Self>) {}

        fn edgeless_select_tool(
            &mut self,
            tool: EdgelessTool,
            _: &mut Window,
            cx: &mut Context<Self>,
        ) {
            if self.apply_select {
                self.tool = tool;
                cx.notify();
            }
        }

        fn edgeless_record_creation_props(
            &mut self,
            _: super::super::EdgelessPropsKey,
            _: serde_json::Value,
            _: &mut Context<Self>,
        ) {
        }

        fn edgeless_set_brush_color(
            &mut self,
            _: bool,
            _: String,
            _: &mut Window,
            _: &mut Context<Self>,
        ) {
        }

        fn edgeless_set_brush_width(
            &mut self,
            _: bool,
            _: f64,
            _: &mut Window,
            _: &mut Context<Self>,
        ) {
        }
    }

    impl Render for ToolbarView {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let palette = self.theme.palette();
            let vp = window.viewport_size();
            let width = f32::from(vp.width);
            let height = f32::from(vp.height);
            div()
                .size_full()
                .bg(palette.panel)
                .child(build_edgeless_toolbar(
                    self.tool,
                    self.tool.is_shape().then_some(ShapePickerVisualState {
                        active_shape: ShapePreset::Rect,
                        progress: 1.0,
                        interactive: true,
                    }),
                    (brush_panel::DEFAULT_BRUSH_COLOR, BRUSH_LINE_WIDTHS[0]),
                    &crate::edgeless::EdgelessDefaults::default(),
                    &[],
                    width,
                    height,
                    false,
                    Direction::Ltr,
                    0.0,
                    0.0,
                    &palette,
                    self.theme,
                    Locale::En,
                    cx,
                ))
                .child(build_zoom_controls(
                    1.0,
                    width,
                    true,
                    0,
                    Direction::Ltr,
                    0.0,
                    0.0,
                    &palette,
                    self.theme,
                    Locale::En,
                    |_, _, _, _| {},
                    |_, _, _, _| {},
                    |_, _, _, _| {},
                    |_, _, _, _| {},
                    cx,
                ))
        }
    }

    fn click_id<V: 'static>(
        platform: &HeadlessPlatform,
        app: &ui::ApplicationHandle,
        win: ui::WindowHandle<V>,
        id: &str,
    ) {
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        platform.run_until_parked();
        let snap = app
            .update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
            .unwrap();
        let b = snap
            .elements
            .get(id)
            .unwrap_or_else(|| {
                panic!(
                    "missing {id} in {:?}",
                    snap.elements.keys().collect::<Vec<_>>()
                )
            })
            .bounds;
        let pos = point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5));
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            position: pos,
            button: MouseButton::Left,
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            position: pos,
            button: MouseButton::Left,
            modifiers: Default::default(),
            click_count: 1,
        }));
        hw.request_frame();
        platform.run_until_parked();
    }

    #[test]
    fn creation_toolbar_stays_single_row_and_stacks_with_zoom_at_narrow_widths() {
        for width in [
            160, 179, 180, 226, 239, 240, 320, 395, 396, 480, 734, 800, 1280,
        ] {
            let platform = HeadlessPlatform::new(width, 320, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let handle = app.update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ToolbarView {
                        theme: PlaygroundTheme::Light,
                        tool: EdgelessTool::Shape(ShapePreset::Rect),
                        apply_select: false,
                    })
                })
                .unwrap()
            });
            platform.windows()[0].request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let elements = &window.frame_snapshot().elements;
                        let lay = layout::ToolbarLayout::for_viewport(width as f32);
                        let bar = elements["chrome.edgeless_toolbar"].bounds;
                        let zoom = elements["chrome.edgeless_zoom"].bounds;
                        let shape = elements["chrome.edgeless_toolbar.shape_picker"].bounds;
                        assert_eq!(
                            bar.height,
                            layout::TOOLBAR_HEIGHT,
                            "{width}: single 64px row"
                        );
                        assert!(bar.x >= 0.0, "{width}: bar left {bar:?}");
                        assert!(
                            bar.x + bar.width <= width as f32 + 0.5,
                            "{width}: bar right overflows {bar:?}"
                        );
                        for id in [
                            "chrome.edgeless_toolbar.select",
                            "chrome.edgeless_toolbar.frame",
                            "chrome.edgeless_toolbar.connector",
                            "chrome.edgeless_toolbar.link",
                            "chrome.edgeless_toolbar.quick_more",
                            "chrome.edgeless_toolbar.senior_prev",
                            "chrome.edgeless_toolbar.senior_next",
                            "chrome.edgeless_toolbar.note",
                            "chrome.edgeless_toolbar.brush",
                            "chrome.edgeless_toolbar.eraser",
                            "chrome.edgeless_toolbar.shape",
                            "chrome.edgeless_toolbar.mindmap",
                        ] {
                            if let Some(el) = elements.get(id) {
                                assert!(
                                    el.bounds.x >= bar.x + 1.0 + lay.padding_x - 0.5,
                                    "{width}: {id} left overflows padding {:?} vs {bar:?}",
                                    el.bounds
                                );
                                assert!(
                                    el.bounds.x + el.bounds.width
                                        <= bar.x + bar.width - lay.padding_x - 1.0 + 0.5,
                                    "{width}: {id} right overflows padding {:?} vs {bar:?}",
                                    el.bounds
                                );
                            }
                        }
                        assert!(zoom.x >= 0.0, "{width}: zoom left {zoom:?}");
                        assert!(
                            zoom.x + zoom.width <= width as f32 + 0.5,
                            "{width}: zoom right overflows {zoom:?}"
                        );
                        if width >= 1280 {
                            assert!(zoom.x + zoom.width <= bar.x, "{width}: side-by-side");
                            assert!(shape.y + shape.height <= bar.y, "{width}: shape above bar");
                        } else if width <= 800 {
                            assert!(
                                zoom.y + zoom.height <= bar.y,
                                "{width}: zoom must stack above 64px toolbar"
                            );
                            assert!(
                                shape.y + shape.height <= zoom.y,
                                "{width}: shape must sit above stacked zoom"
                            );
                        }
                        if width >= 734 {
                            for id in [
                                "chrome.edgeless_toolbar.select",
                                "chrome.edgeless_toolbar.frame",
                                "chrome.edgeless_toolbar.connector",
                                "chrome.edgeless_toolbar.link",
                                "chrome.edgeless_toolbar.note",
                                "chrome.edgeless_toolbar.brush",
                                "chrome.edgeless_toolbar.eraser",
                                "chrome.edgeless_toolbar.shape",
                                "chrome.edgeless_toolbar.mindmap",
                            ] {
                                let el = &elements[id];
                                assert!(el.interactive, "{width}: {id}");
                                assert!(
                                    el.bounds.x >= bar.x - 0.5
                                        && el.bounds.x + el.bounds.width <= bar.x + bar.width + 0.5,
                                    "{width}: {id} outside bar: {:?} vs {:?}",
                                    el.bounds,
                                    bar
                                );
                            }
                        } else if width == 480 {
                            assert!(elements.contains_key("chrome.edgeless_toolbar.select"));
                            assert!(elements.contains_key("chrome.edgeless_toolbar.link"));
                            assert!(elements.contains_key("chrome.edgeless_toolbar.senior_prev"));
                            assert!(elements.contains_key("chrome.edgeless_toolbar.senior_next"));
                        } else if width <= 226 {
                            assert!(elements.contains_key("chrome.edgeless_toolbar.select"));
                            assert!(elements.contains_key("chrome.edgeless_toolbar.quick_more"));
                        }
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn default_toggle_frame_menu_mindmap_text_and_narrow_more_reach_all_tools() {
        // Wide viewport: Select <-> Hand toggle, Frame -> Present, Mindmap -> Text.
        let platform = HeadlessPlatform::new(1280, 400, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ToolbarView {
                        theme: PlaygroundTheme::Light,
                        tool: EdgelessTool::Select,
                        apply_select: true,
                    })
                })
            })
            .unwrap();

        click_id(&platform, &app, win, "chrome.edgeless_toolbar.select");
        assert_eq!(
            app.update(|cx| win.update(cx, |v, _, _| v.tool)).unwrap(),
            EdgelessTool::Hand
        );
        click_id(&platform, &app, win, "chrome.edgeless_toolbar.note");
        assert_eq!(
            app.update(|cx| win.update(cx, |v, _, _| v.tool)).unwrap(),
            EdgelessTool::Note
        );
        // Clicking Default recalls Hand (the last default tool).
        click_id(&platform, &app, win, "chrome.edgeless_toolbar.select");
        assert_eq!(
            app.update(|cx| win.update(cx, |v, _, _| v.tool)).unwrap(),
            EdgelessTool::Hand
        );
        // Frame opens frame_menu -> Present activates Presentation.
        click_id(&platform, &app, win, "chrome.edgeless_toolbar.frame");
        click_id(
            &platform,
            &app,
            win,
            "chrome.edgeless_toolbar.frame_menu.present",
        );
        assert_eq!(
            app.update(|cx| win.update(cx, |v, _, _| v.tool)).unwrap(),
            EdgelessTool::Present
        );
        // Mindmap opens mindmap_menu -> Text activates Text tool.
        click_id(&platform, &app, win, "chrome.edgeless_toolbar.mindmap");
        click_id(&platform, &app, win, "chrome.edgeless_toolbar.mindmap.text");
        assert_eq!(
            app.update(|cx| win.update(cx, |v, _, _| v.tool)).unwrap(),
            EdgelessTool::Text
        );

        // 480px viewport: senior pagination cycles through Note -> Pen+Eraser -> Shape -> Mindmap.
        let p480 = HeadlessPlatform::new(480, 400, 1.0);
        let app480 = Application::with_platform(p480.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win480 = app480
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ToolbarView {
                        theme: PlaygroundTheme::Light,
                        tool: EdgelessTool::Select,
                        apply_select: true,
                    })
                })
            })
            .unwrap();
        click_id(
            &p480,
            &app480,
            win480,
            "chrome.edgeless_toolbar.senior_next",
        );
        click_id(&p480, &app480, win480, "chrome.edgeless_toolbar.eraser");
        assert_eq!(
            app480
                .update(|cx| win480.update(cx, |v, _, _| v.tool))
                .unwrap(),
            EdgelessTool::Eraser
        );
        click_id(&p480, &app480, win480, "chrome.edgeless_toolbar.brush");
        assert_eq!(
            app480
                .update(|cx| win480.update(cx, |v, _, _| v.tool))
                .unwrap(),
            EdgelessTool::Brush
        );

        // 226px split-pane viewport: More menu exposes Present & Text.
        let p226 = HeadlessPlatform::new(226, 400, 1.0);
        let app226 = Application::with_platform(p226.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win226 = app226
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ToolbarView {
                        theme: PlaygroundTheme::Light,
                        tool: EdgelessTool::Select,
                        apply_select: true,
                    })
                })
            })
            .unwrap();
        click_id(&p226, &app226, win226, "chrome.edgeless_toolbar.quick_more");
        click_id(
            &p226,
            &app226,
            win226,
            "chrome.edgeless_toolbar.quick_more_menu.present",
        );
        assert_eq!(
            app226
                .update(|cx| win226.update(cx, |v, _, _| v.tool))
                .unwrap(),
            EdgelessTool::Present
        );
    }

    #[test]
    fn hovered_edgeless_buttons_show_pressed_pixels_until_release() {
        let cases: &[(EdgelessTool, &[&str])] = &[
            (
                EdgelessTool::Select,
                &[
                    "chrome.edgeless_zoom.in",
                    "chrome.edgeless_zoom.out",
                    "chrome.edgeless_zoom.reset",
                    "chrome.edgeless_zoom.fit",
                    "chrome.edgeless_toolbar.select",
                    "chrome.edgeless_toolbar.link",
                ],
            ),
            (
                EdgelessTool::Shape(ShapePreset::Rect),
                &["chrome.edgeless_toolbar.shape.rect"],
            ),
            (
                EdgelessTool::Brush,
                &[
                    "chrome.edgeless_toolbar.brush_color.black",
                    "chrome.edgeless_toolbar.brush_width.2",
                ],
            ),
        ];
        for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
            let platform = HeadlessPlatform::new(800, 320, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let win = app
                .update(|cx| {
                    cx.open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(|_| ToolbarView {
                            theme,
                            tool: EdgelessTool::Select,
                            apply_select: false,
                        })
                    })
                })
                .unwrap();
            let hw = platform.windows().into_iter().next().unwrap();

            for &(tool, ids) in cases {
                app.update(|cx| {
                    win.update(cx, |view, _, cx| {
                        view.tool = tool;
                        cx.notify();
                    })
                    .unwrap();
                });
                hw.request_frame();
                platform.advance_clock(Duration::from_millis(300));
                platform.run_until_parked();
                hw.request_frame();
                let snapshot = app
                    .update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
                    .unwrap();

                for &id in ids {
                    let b = snapshot.elements[id].bounds;
                    let position = point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0));
                    let move_pointer = |position| {
                        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                            position,
                            pressed_button: None,
                            modifiers: Default::default(),
                        }));
                    };
                    let sample = || {
                        hw.request_frame();
                        platform.run_until_parked();
                        let image = app
                            .update(|cx| win.update(cx, |_, window, _| window.render_to_image()))
                            .unwrap()
                            .unwrap();
                        image::imageops::crop_imm(
                            &image,
                            b.x as u32,
                            b.y as u32,
                            b.width as u32,
                            b.height as u32,
                        )
                        .to_image()
                    };

                    move_pointer(point(px(1.0), px(1.0)));
                    let idle = sample();
                    move_pointer(position);
                    let hovered = sample();
                    hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                        position,
                        button: MouseButton::Left,
                        modifiers: Default::default(),
                        click_count: 1,
                        first_mouse: false,
                    }));
                    let pressed = sample();
                    hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                        position,
                        button: MouseButton::Left,
                        modifiers: Default::default(),
                        click_count: 1,
                    }));
                    let released = sample();

                    assert!(idle != hovered, "{theme:?} {id} must show hover feedback");
                    assert!(
                        hovered != pressed,
                        "{theme:?} {id} must show pressed feedback during hover"
                    );
                    assert!(released == hovered, "{theme:?} {id} must restore hover");
                }
            }
        }
    }

    #[test]
    fn shape_picker_uses_official_general_and_scribbled_shape_icons() {
        let expected = [
            (ShapePreset::Rect, icons::SQUARE),
            (ShapePreset::Ellipse, icons::ELLIPSE),
            (ShapePreset::Diamond, icons::DIAMOND),
            (ShapePreset::Triangle, icons::TRIANGLE),
            (ShapePreset::RoundedRect, icons::ROUNDED_RECTANGLE),
        ];
        assert_eq!(SHAPE_PICKER_VARIANTS.len(), expected.len());
        for ((_, _, icon_name, preset), (expected_preset, expected_icon)) in
            SHAPE_PICKER_VARIANTS.iter().zip(expected.iter())
        {
            assert_eq!(preset, expected_preset);
            assert_eq!(*icon_name, expected_icon.name);
            assert_eq!(icons::icon_by_name(icon_name), Some(expected_icon));
        }

        for (preset, expected) in [
            (ShapePreset::Rect, icons::SCRIBBLED_SQUARE),
            (ShapePreset::Ellipse, icons::SCRIBBLED_ELLIPSE),
            (ShapePreset::Diamond, icons::SCRIBBLED_DIAMOND),
            (ShapePreset::Triangle, icons::SCRIBBLED_TRIANGLE),
            (ShapePreset::RoundedRect, icons::SCRIBBLED_ROUNDED_RECTANGLE),
        ] {
            assert_eq!(preset.scribbled_icon(), &expected);
            assert_eq!(icons::icon_by_name(expected.name), Some(&expected));
        }

        let platform = HeadlessPlatform::new(800, 320, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ToolbarView {
                        theme: PlaygroundTheme::Light,
                        tool: EdgelessTool::Shape(ShapePreset::Rect),
                        apply_select: false,
                    })
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        platform.run_until_parked();
        let (snapshot, image) = app
            .update(|cx| {
                win.update(cx, |_, window, _| {
                    (
                        window.frame_snapshot().clone(),
                        window.render_to_image().unwrap(),
                    )
                })
            })
            .unwrap();
        let b = snapshot.elements["chrome.edgeless_toolbar.shape.ellipse"].bounds;
        let crop = image::imageops::crop_imm(
            &image,
            b.x as u32,
            b.y as u32,
            b.width as u32,
            b.height as u32,
        )
        .to_image();
        let bg = *crop.get_pixel(0, 0);
        let ink_pixels = crop.pixels().filter(|px| **px != bg).count();
        assert!(
            ink_pixels >= 16,
            "official EllipseIcon must paint visible pixels inside shape.ellipse button, got {ink_pixels}"
        );
    }

    struct ShortToolbarView {
        tool: EdgelessTool,
        touch_mode: bool,
        direction: Direction,
        safe_bottom: f32,
    }

    impl EdgelessToolbarHost for ShortToolbarView {
        fn edgeless_present_icon() -> &'static [u8] {
            icons::FRAME.svg.as_bytes()
        }
        fn edgeless_active_tool(&self) -> EdgelessTool {
            self.tool
        }
        fn edgeless_active_shape_type(&self) -> ShapePreset {
            ShapePreset::Rect
        }
        fn edgeless_mindmap_style(&self) -> MindmapStyle {
            MindmapStyle::One
        }
        fn edgeless_toggle_shape_picker(&mut self, _: &mut Window, _: &mut Context<Self>) {}
        fn edgeless_select_tool(
            &mut self,
            tool: EdgelessTool,
            _: &mut Window,
            cx: &mut Context<Self>,
        ) {
            self.tool = tool;
            cx.notify();
        }
        fn edgeless_record_creation_props(
            &mut self,
            _: super::super::EdgelessPropsKey,
            _: serde_json::Value,
            _: &mut Context<Self>,
        ) {
        }
        fn edgeless_set_brush_color(
            &mut self,
            _: bool,
            _: String,
            _: &mut Window,
            _: &mut Context<Self>,
        ) {
        }
        fn edgeless_set_brush_width(
            &mut self,
            _: bool,
            _: f64,
            _: &mut Window,
            _: &mut Context<Self>,
        ) {
        }
    }

    impl Render for ShortToolbarView {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = PlaygroundTheme::Light;
            let palette = theme.palette();
            let vp = window.viewport_size();
            let width = f32::from(vp.width);
            let height = f32::from(vp.height);
            div()
                .size_full()
                .bg(palette.panel)
                .child(if self.touch_mode {
                    build_mobile_zoom_ruler(
                        1.0,
                        width,
                        true,
                        true,
                        0,
                        self.direction,
                        0.0,
                        self.safe_bottom,
                        &palette,
                        theme,
                        Locale::En,
                        |_, _, _, _| {},
                        cx,
                    )
                } else {
                    build_zoom_controls(
                        1.0,
                        width,
                        true,
                        0,
                        self.direction,
                        0.0,
                        self.safe_bottom,
                        &palette,
                        theme,
                        Locale::En,
                        |_, _, _, _| {},
                        |_, _, _, _| {},
                        |_, _, _, _| {},
                        |_, _, _, _| {},
                        cx,
                    )
                })
                .child(build_edgeless_toolbar(
                    self.tool,
                    None,
                    (brush_panel::DEFAULT_BRUSH_COLOR, BRUSH_LINE_WIDTHS[0]),
                    &crate::edgeless::EdgelessDefaults::default(),
                    &[],
                    width,
                    height,
                    self.touch_mode,
                    self.direction,
                    0.0,
                    self.safe_bottom,
                    &palette,
                    theme,
                    Locale::En,
                    cx,
                ))
        }
    }

    #[test]
    fn quick_more_menu_stays_unclipped_and_clickable_on_short_narrow_viewports() {
        for (label, w, h, touch_mode, direction, safe_bottom) in [
            ("desktop_226x260_ltr", 226, 260, false, Direction::Ltr, 0.0),
            (
                "touch_240x320_safe34_ltr",
                240,
                320,
                true,
                Direction::Ltr,
                34.0,
            ),
            (
                "touch_160x200_safe34_ltr",
                160,
                200,
                true,
                Direction::Ltr,
                34.0,
            ),
            (
                "touch_160x200_safe34_rtl",
                160,
                200,
                true,
                Direction::Rtl,
                34.0,
            ),
        ] {
            let platform = HeadlessPlatform::new(w, h, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let win = app
                .update(|cx| {
                    cx.open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(|_| ShortToolbarView {
                            tool: EdgelessTool::Select,
                            touch_mode,
                            direction,
                            safe_bottom,
                        })
                    })
                })
                .unwrap();

            click_id(&platform, &app, win, "chrome.edgeless_toolbar.quick_more");
            let hw = platform.windows().into_iter().next().unwrap();
            hw.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                win.update(cx, |_, window, _| {
                    let elements = &window.frame_snapshot().elements;
                    for id in [
                        "chrome.edgeless_toolbar.quick_more_menu.frame",
                        "chrome.edgeless_toolbar.quick_more_menu.present",
                    ] {
                        let b = elements
                            .get(id)
                            .unwrap_or_else(|| panic!("{label}: missing {id}"))
                            .bounds;
                        assert!(
                            b.y >= 8.0 && b.x >= 0.0 && b.x + b.width <= w as f32 + 0.5,
                            "{label}: {id} clipped or out of bounds: {b:?}"
                        );
                    }
                })
                .unwrap();
            });

            click_id(
                &platform,
                &app,
                win,
                "chrome.edgeless_toolbar.quick_more_menu.frame",
            );
            assert_eq!(
                app.update(|cx| win.update(cx, |v, _, _| v.tool)).unwrap(),
                EdgelessTool::Frame,
                "{label}: Frame must be clickable in compact quick_more_menu"
            );

            click_id(&platform, &app, win, "chrome.edgeless_toolbar.quick_more");
            click_id(
                &platform,
                &app,
                win,
                "chrome.edgeless_toolbar.quick_more_menu.present",
            );
            assert_eq!(
                app.update(|cx| win.update(cx, |v, _, _| v.tool)).unwrap(),
                EdgelessTool::Present,
                "{label}: Present must be clickable in compact quick_more_menu"
            );

            if w <= 160 {
                click_id(&platform, &app, win, "chrome.edgeless_toolbar.quick_more");
                click_id(
                    &platform,
                    &app,
                    win,
                    "chrome.edgeless_toolbar.quick_more_menu.note",
                );
                assert_eq!(
                    app.update(|cx| win.update(cx, |v, _, _| v.tool)).unwrap(),
                    EdgelessTool::Note,
                    "{label}: second-row Note must be clickable in compact quick_more_menu"
                );
            }
        }
    }

    #[test]
    fn frame_menu_stays_above_toolbar_and_clickable_on_short_viewport() {
        let platform = HeadlessPlatform::new(448, 160, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ShortToolbarView {
                        tool: EdgelessTool::Select,
                        touch_mode: false,
                        direction: Direction::Ltr,
                        safe_bottom: 34.0,
                    })
                })
            })
            .unwrap();

        click_id(&platform, &app, win, "chrome.edgeless_toolbar.frame");
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let elements = &window.frame_snapshot().elements;
                let bar = elements["chrome.edgeless_toolbar"].bounds;
                for id in [
                    "chrome.edgeless_toolbar.frame_menu.frame",
                    "chrome.edgeless_toolbar.frame_menu.present",
                ] {
                    let b = elements
                        .get(id)
                        .unwrap_or_else(|| panic!("448x160: missing {id}"))
                        .bounds;
                    assert!(
                        b.y >= 8.0 && b.y + b.height <= bar.y + 0.5,
                        "448x160: {id} clipped or overlaps toolbar (menu={b:?}, bar={bar:?})"
                    );
                }
            })
            .unwrap();
        });

        click_id(
            &platform,
            &app,
            win,
            "chrome.edgeless_toolbar.frame_menu.present",
        );
        assert_eq!(
            app.update(|cx| win.update(cx, |v, _, _| v.tool)).unwrap(),
            EdgelessTool::Present
        );

        click_id(&platform, &app, win, "chrome.edgeless_toolbar.frame");
        click_id(
            &platform,
            &app,
            win,
            "chrome.edgeless_toolbar.frame_menu.frame",
        );
        assert_eq!(
            app.update(|cx| win.update(cx, |v, _, _| v.tool)).unwrap(),
            EdgelessTool::Frame
        );
    }

    #[test]
    fn zoom_bar_start_inset_preserves_safe_start_when_bar_fits_in_narrow_viewport() {
        let zoom_w = zoom_bar::zoom_bar_width(true);
        let inset = layout::zoom_bar_start_inset(160.0, true, 44.0);
        assert!(
            inset >= 44.0 && inset + zoom_w <= 160.0,
            "touch 160px safe_start=44 must preserve safe_start without overflow: inset={inset}, zoom_w={zoom_w}"
        );
        // Verify LTR & RTL bounds stay inside [0, 160] and clear safe_start.
        let ltr_left = inset;
        let ltr_right = inset + zoom_w;
        assert!(ltr_left >= 44.0 && ltr_right <= 160.0);
        let rtl_left = 160.0 - inset - zoom_w;
        let rtl_right = 160.0 - inset;
        assert!(rtl_left >= 0.0 && rtl_right <= 160.0 - 44.0);
    }

    #[test]
    fn connector_and_mindmap_second_panels_show_anchored_tooltips_above_without_overlap() {
        use std::time::Duration;
        use ui::{Modifiers, MouseMoveEvent, PlatformInput, point};

        let hover_assert = |platform: &HeadlessPlatform,
                            app: &ui::ApplicationHandle,
                            win: ui::WindowHandle<ToolbarView>,
                            btn_id: &str,
                            tip_id: &str,
                            expected: &str,
                            win_w: f32,
                            win_h: f32| {
            let hw = platform.windows()[0].clone();
            hw.request_frame();
            platform.run_until_parked();
            let btn_bounds = app.update(|cx| {
                win.update(cx, |_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .get(btn_id)
                        .unwrap_or_else(|| panic!("missing button {btn_id}"))
                        .bounds
                })
                .unwrap()
            });
            let cx_pt = btn_bounds.x + btn_bounds.width * 0.5;
            let cy_pt = btn_bounds.y + btn_bounds.height * 0.5;
            hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(cx_pt), px(cy_pt)),
                pressed_button: None,
                modifiers: Modifiers::default(),
            }));
            platform.run_until_parked();
            platform.advance_clock(Duration::from_millis(600));
            hw.request_frame();
            platform.run_until_parked();
            let tip = app.update(|cx| {
                win.update(cx, |_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .get(tip_id)
                        .cloned()
                        .unwrap_or_else(|| panic!("missing tooltip {tip_id}"))
                })
                .unwrap()
            });
            assert_eq!(tip.text.as_deref(), Some(expected), "{tip_id}");
            let gap = btn_bounds.y - (tip.bounds.y + tip.bounds.height);
            assert!(
                gap >= 4.0,
                "{tip_id}: expected >= 4px above button, got gap={gap} (tip={:?}, btn={:?})",
                tip.bounds,
                btn_bounds
            );
            assert!(
                tip.bounds.x >= -0.5
                    && tip.bounds.y >= -0.5
                    && tip.bounds.x + tip.bounds.width <= win_w + 0.5
                    && tip.bounds.y + tip.bounds.height <= win_h + 0.5,
                "{tip_id}: clipped outside {win_w}x{win_h}: {:?}",
                tip.bounds
            );
            // Move away to clear tooltip before next button.
            hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(2.0), px(2.0)),
                pressed_button: None,
                modifiers: Modifiers::default(),
            }));
            platform.run_until_parked();
            hw.request_frame();
            platform.run_until_parked();
        };

        // 1. Wide 1280x400: Connector mode tooltips (Curve / Elbowed / Straight)
        //    and Mindmap tooltips (Mind Map M on style_1..style_4, Edgeless Text T on +T).
        let platform = HeadlessPlatform::new(1280, 400, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ToolbarView {
                        theme: PlaygroundTheme::Light,
                        tool: EdgelessTool::Connector,
                        apply_select: true,
                    })
                })
            })
            .unwrap();

        for (id, expected) in [
            ("curve", "Curve"),
            ("elbow", "Elbowed"),
            ("straight", "Straight"),
        ] {
            hover_assert(
                &platform,
                &app,
                win,
                &format!("chrome.edgeless_toolbar.connector_mode.{id}"),
                &format!("chrome.edgeless_toolbar.connector_mode.{id}.tooltip"),
                expected,
                1280.0,
                400.0,
            );
        }

        // Open Mindmap menu and verify all 4 style cards + Edgeless Text button.
        click_id(&platform, &app, win, "chrome.edgeless_toolbar.mindmap");
        for id in ["style_1", "style_4", "style_3", "style_2"] {
            hover_assert(
                &platform,
                &app,
                win,
                &format!("chrome.edgeless_toolbar.mindmap.{id}"),
                &format!("chrome.edgeless_toolbar.mindmap.{id}.tooltip"),
                "Mind Map M",
                1280.0,
                400.0,
            );
        }
        hover_assert(
            &platform,
            &app,
            win,
            "chrome.edgeless_toolbar.mindmap.text",
            "chrome.edgeless_toolbar.mindmap.text.tooltip",
            "Edgeless Text T",
            1280.0,
            400.0,
        );

        // 2. Narrow 360x400 viewport: Connector tooltips remain viewport-clamped and >= 4px above.
        let p360 = HeadlessPlatform::new(360, 400, 1.0);
        let app360 = Application::with_platform(p360.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win360 = app360
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ToolbarView {
                        theme: PlaygroundTheme::Dark,
                        tool: EdgelessTool::Connector,
                        apply_select: true,
                    })
                })
            })
            .unwrap();
        for (id, expected) in [("curve", "Curve"), ("straight", "Straight")] {
            hover_assert(
                &p360,
                &app360,
                win360,
                &format!("chrome.edgeless_toolbar.connector_mode.{id}"),
                &format!("chrome.edgeless_toolbar.connector_mode.{id}.tooltip"),
                expected,
                360.0,
                400.0,
            );
        }
    }
}
