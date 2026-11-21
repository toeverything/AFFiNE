//! Screen-space Edgeless authoring toolbar, shape picker popover, and zoom controls.

pub(super) mod creation_panel;
pub(super) mod mindmap_menu;
mod motion;
mod presets;
mod zoom_bar;

use blocksuite_playground_doc::read::MindmapStyle;
use ui::{AnyElement, Context, MouseButton, Window, canvas, div, prelude::*, px};

pub(super) use super::BRUSH_LINE_WIDTHS;
pub(super) use super::brush_panel::BrushPanelMotion;
pub(super) use super::{
    EDGELESS_VIEWPORT_ID, HIGHLIGHTER_LINE_WIDTHS, ZOOM_BAR_MARGIN, ZOOM_BAR_PAD, ZOOM_BAR_RADIUS,
    ZOOM_BTN_HEIGHT, ZOOM_BTN_RADIUS, brush_panel,
};
pub(super) use crate::block_flow::FlowRect;
use crate::i18n::Locale;
pub(super) use crate::overlays::{
    EaseOut, HoverController, OVERLAY_MOTION_MS, Placement, Presence, TOOLTIP_OFFSET, place_popover,
};
pub(super) use crate::theme::{FONT_SANS, IconPaint, Palette, PlaygroundTheme};

pub(crate) use motion::{EdgelessChromeMotionState, bind_chrome_button};
use motion::{chrome_motion_for_view, chrome_tooltip_element, chrome_viewport_probe};
use presets::TooltipOwner;
pub(crate) use presets::{BRUSH_TOOL_SWATCH_SPECS, ChromeHoverTarget};
pub use zoom_bar::build_zoom_controls;
use zoom_bar::{zoom_bar_bottom, zoom_bar_height, zoom_bar_stacks_above_toolbar, zoom_bar_width};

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
        use ui_tokens::icons;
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

const BAR_MARGIN: f32 = 12.0;
const BAR_INNER_INSET: f32 = 4.0;
const BAR_PAD: f32 = BAR_INNER_INSET - 1.0;
const BAR_RADIUS: f32 = 8.0;
const BAR_INSET: f32 = 8.0;
const BTN_SIZE: f32 = 28.0;
const PRESENT_WIDTH: f32 = 36.0;
const BTN_RADIUS: f32 = 4.0;
const BTN_GAP: f32 = 2.0;
const TOOL_COUNT: usize = 12;
/// Rows the toolbar wraps into before its buttons shrink.
const MAX_TOOL_ROWS: usize = 3;

const SHAPE_PICKER_VARIANTS: [(&str, &str, &str, ShapePreset); 5] = [
    (
        "shape-rect",
        "rect",
        ui_tokens::icons::SQUARE.name,
        ShapePreset::Rect,
    ),
    (
        "shape-ellipse",
        "ellipse",
        ui_tokens::icons::ELLIPSE.name,
        ShapePreset::Ellipse,
    ),
    (
        "shape-diamond",
        "diamond",
        ui_tokens::icons::DIAMOND.name,
        ShapePreset::Diamond,
    ),
    (
        "shape-triangle",
        "triangle",
        ui_tokens::icons::TRIANGLE.name,
        ShapePreset::Triangle,
    ),
    (
        "shape-rounded-rect",
        "rounded_rect",
        ui_tokens::icons::ROUNDED_RECTANGLE.name,
        ShapePreset::RoundedRect,
    ),
];

struct ToolbarLayout {
    left: f32,
    width: f32,
    height: f32,
    button_gap: f32,
    button_scale: f32,
    tools_per_row: usize,
}

impl ToolbarLayout {
    /// One row when every tool fits, else the fewest rows whose full-size buttons fit, else
    /// `MAX_TOOL_ROWS` rows of smaller buttons.
    fn for_viewport(viewport_width: f32) -> Self {
        let available = (viewport_width - 2.0 * BAR_INSET - 2.0 * BAR_INNER_INSET).max(0.0);
        let buttons_width = |tools: usize| (tools - 1) as f32 * BTN_SIZE + PRESENT_WIDTH;
        let row_width = |tools: usize| buttons_width(tools) + (tools - 1) as f32 * BTN_GAP;
        let (rows, button_gap, button_scale) = if available >= buttons_width(TOOL_COUNT) {
            let gap =
                ((available - buttons_width(TOOL_COUNT)) / (TOOL_COUNT - 1) as f32).min(BTN_GAP);
            (1, gap, 1.0)
        } else if let Some(rows) =
            (2..=MAX_TOOL_ROWS).find(|&rows| row_width(TOOL_COUNT.div_ceil(rows)) <= available)
        {
            (rows, BTN_GAP, 1.0)
        } else {
            let tools = TOOL_COUNT.div_ceil(MAX_TOOL_ROWS);
            let gap = BTN_GAP.min(available / (2 * tools) as f32);
            let scale = ((available - (tools - 1) as f32 * gap) / buttons_width(tools)).min(1.0);
            (MAX_TOOL_ROWS, gap, scale)
        };
        let tools_per_row = TOOL_COUNT.div_ceil(rows);
        let width = buttons_width(tools_per_row) * button_scale
            + (tools_per_row - 1) as f32 * button_gap
            + 2.0 * BAR_INNER_INSET;
        Self {
            left: ((viewport_width - width) * 0.5).round().max(BAR_INSET),
            width,
            height: rows as f32 * BTN_SIZE + (rows - 1) as f32 * BTN_GAP + 2.0 * BAR_INNER_INSET,
            button_gap,
            button_scale,
            tools_per_row,
        }
    }
}

/// The top edge of `chrome.edgeless_toolbar` in a viewport of this size. Popovers above the
/// canvas stop there.
pub(crate) fn edgeless_toolbar_top(viewport_width: f32, viewport_height: f32) -> f32 {
    viewport_height - BAR_MARGIN - ToolbarLayout::for_viewport(viewport_width).height
}

/// Canvas-local bounds of the creation bar and zoom bar, in bottom-to-top order when stacked.
pub fn edgeless_bottom_bar_bounds(
    viewport_width: f32,
    viewport_height: f32,
    creation_visible: bool,
    touch_mode: bool,
    direction: ui::Direction,
    safe_area: ui::Edges<ui::Pixels>,
) -> [Option<FlowRect>; 2] {
    let layout = ToolbarLayout::for_viewport(viewport_width);
    let safe_start = f32::from(match direction {
        ui::Direction::Ltr => safe_area.left,
        ui::Direction::Rtl => safe_area.right,
    })
    .max(0.0);
    let zoom_width = zoom_bar_width(touch_mode);
    let zoom_height = zoom_bar_height(touch_mode);
    let zoom_start = ZOOM_BAR_MARGIN + safe_start;
    let zoom_left = match direction {
        ui::Direction::Ltr => zoom_start,
        ui::Direction::Rtl => viewport_width - zoom_start - zoom_width,
    };
    let zoom_bottom = zoom_bar_bottom(
        &layout,
        touch_mode,
        creation_visible,
        safe_area.bottom.into(),
    );
    [
        creation_visible.then_some(FlowRect::new(
            layout.left,
            viewport_height - BAR_MARGIN - layout.height,
            layout.width,
            layout.height,
        )),
        Some(FlowRect::new(
            zoom_left,
            viewport_height - zoom_bottom - zoom_height,
            zoom_width,
            zoom_height,
        )),
    ]
}

fn active_pill_opacity(theme: PlaygroundTheme) -> f32 {
    if theme == PlaygroundTheme::Dark {
        0.22
    } else {
        0.14
    }
}

/// Bottom screen-space creation toolbar (`chrome.edgeless_toolbar`).
/// Concentric radii: outer `8px`, padding `4px`, buttons `4px` (`28×28`, `2px` gap).
#[allow(clippy::too_many_arguments)]
pub fn build_edgeless_toolbar<V: EdgelessToolbarHost>(
    tool: EdgelessTool,
    shape_picker_state: Option<ShapePickerVisualState>,
    brush_style: (&str, f64),
    defaults: &super::EdgelessDefaults,
    viewport_width: f32,
    touch_mode: bool,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    cx: &mut Context<V>,
) -> AnyElement {
    let motion = chrome_motion_for_view(cx);
    let shape_picker_open = shape_picker_state.as_ref().is_some_and(|s| s.interactive);
    motion.update(cx, |s, cx| {
        s.sync_toolbar_state(tool, shape_picker_open, cx);
    });

    let shadows = theme.shadows("--affine-toolbar-shadow");
    let tools: [(&'static str, &'static str, &'static str, EdgelessTool); TOOL_COUNT] = [
        (
            "edgeless-tool-select",
            "select",
            "SelectIcon",
            EdgelessTool::Select,
        ),
        ("edgeless-tool-hand", "hand", "HandIcon", EdgelessTool::Hand),
        (
            "edgeless-tool-note",
            "note",
            "NoteShadowDuotoneIcon",
            EdgelessTool::Note,
        ),
        (
            "edgeless-tool-shape",
            "shape",
            "ShapeIcon",
            EdgelessTool::Shape(ShapePreset::Rect),
        ),
        (
            "edgeless-tool-connector",
            "connector",
            "ConnectorEIcon",
            EdgelessTool::Connector,
        ),
        (
            "edgeless-tool-brush",
            "brush",
            "PenIcon",
            EdgelessTool::Brush,
        ),
        (
            "edgeless-tool-eraser",
            "eraser",
            ui_tokens::icons::ERASER.name,
            EdgelessTool::Eraser,
        ),
        (
            "edgeless-tool-text",
            "text",
            "AddTextIcon",
            EdgelessTool::Text,
        ),
        (
            "edgeless-tool-frame",
            "frame",
            "FrameIcon",
            EdgelessTool::Frame,
        ),
        (
            "edgeless-tool-mindmap",
            "mindmap",
            "MindmapIcon",
            EdgelessTool::Mindmap(MindmapStyle::One),
        ),
        ("edgeless-tool-link", "link", "LinkIcon", EdgelessTool::Link),
        (
            "edgeless-tool-present",
            "present",
            "",
            EdgelessTool::Present,
        ),
    ];

    let layout = ToolbarLayout::for_viewport(viewport_width);
    let row = || div().flex().items_center().gap(px(layout.button_gap));
    let mut tool_row = row();
    let mut bar = div()
        .absolute()
        .left(px(layout.left))
        .bottom(px(BAR_MARGIN))
        .p(px(BAR_PAD))
        .rounded(px(BAR_RADIUS))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .cursor_default()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(BTN_GAP))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot("chrome.edgeless_toolbar", Some(EDGELESS_VIEWPORT_ID));

    for (idx, (el_id, snap_suffix, icon_name, target_tool)) in tools.into_iter().enumerate() {
        let icon_name = match target_tool {
            EdgelessTool::Connector => creation_panel::connector_mode_icon(defaults.connector.mode),
            EdgelessTool::Brush if tool == EdgelessTool::Highlighter => {
                ui_tokens::icons::BRUSH.name
            }
            _ => icon_name,
        };
        if idx > 0 && idx % layout.tools_per_row == 0 {
            bar = bar.child(tool_row);
            tool_row = row();
        }
        let active = tool.lights(target_tool);
        let is_present = target_tool == EdgelessTool::Present;
        let button_width = if is_present { PRESENT_WIDTH } else { BTN_SIZE } * layout.button_scale;
        let target = ChromeHoverTarget::Tool(idx);
        let m_down = motion.clone();
        let icon_color = if active { palette.brand } else { palette.icon };
        let mut btn = div()
            .id(el_id)
            .w(px(button_width))
            .h(px(BTN_SIZE))
            .rounded(px(BTN_RADIUS))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .snapshot(
                format_args!("chrome.edgeless_toolbar.{snap_suffix}"),
                Some("chrome.edgeless_toolbar"),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    m_down.update(cx, |s, cx| s.on_mouse_down(target, cx));
                    let chosen = match target_tool {
                        EdgelessTool::Shape(_) => {
                            if this.edgeless_active_tool().is_shape() {
                                this.edgeless_toggle_shape_picker(window, cx);
                                return;
                            }
                            EdgelessTool::Shape(this.edgeless_active_shape_type())
                        }
                        EdgelessTool::Mindmap(_) => match this.edgeless_active_tool() {
                            EdgelessTool::Mindmap(_) => EdgelessTool::Select,
                            _ => EdgelessTool::Mindmap(this.edgeless_mindmap_style()),
                        },
                        EdgelessTool::Brush
                            if this.edgeless_active_tool() == EdgelessTool::Highlighter =>
                        {
                            EdgelessTool::Highlighter
                        }
                        other => other,
                    };
                    this.edgeless_select_tool(chosen, window, cx);
                }),
            )
            .child(if is_present {
                ui::svg()
                    .data(V::edgeless_present_icon())
                    .size(px(24.0_f32.min(button_width)))
                    .text_color(icon_color)
                    .into_any_element()
            } else {
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        IconPaint::named(icon_name).paint(bounds, icon_color, window, cx);
                    },
                )
                .size(px(18.0_f32.min(button_width)))
                .into_any_element()
            });
        if active {
            btn = btn.bg(palette.brand.opacity(active_pill_opacity(theme)));
        }
        btn = bind_chrome_button(btn, target, &motion, cx, active, palette, theme);
        tool_row = tool_row.child(btn);
    }
    bar = bar.child(tool_row);

    if !shadows.is_empty() {
        bar = bar.shadow(shadows.clone().into());
    }

    let zoom_stacked = zoom_bar_stacks_above_toolbar(viewport_width, touch_mode, true);
    let base_bottom = BAR_MARGIN + layout.height + 8.0;
    let target_bottom = if zoom_stacked {
        base_bottom + zoom_bar_height(touch_mode) + 8.0
    } else {
        base_bottom
    };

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

    let brush_sub = brush_motion
        .filter(|_| {
            !matches!(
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
                shadows.clone(),
                locale,
                cx,
            )
        });

    let mindmap_sub = match tool {
        EdgelessTool::Mindmap(style) => Some(mindmap_menu::build_mindmap_menu(
            style,
            viewport_width,
            target_bottom,
            palette,
            shadows.clone(),
            locale,
            cx,
        )),
        _ => None,
    };

    let shape_sub = shape_picker_state.map(|picker| {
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
            453.0,
            viewport_width,
            bottom,
            palette,
        )
        .opacity(opacity)
        .shadow(shadows.clone().into());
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
                    Some("chrome.edgeless_toolbar.shape_picker"),
                )
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| {
                            icon.paint(bounds, icon_color, window, cx);
                        },
                    )
                    .w(px(16.0))
                    .h(px(16.0)),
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
                            this.edgeless_select_tool(EdgelessTool::Shape(shape_kind), window, cx);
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

    let connector_sub = (tool == EdgelessTool::Connector).then(|| {
        creation_panel::connector_panel(
            &defaults.connector,
            viewport_width,
            target_bottom,
            palette,
            theme,
            shadows,
            locale,
            cx,
        )
    });

    let fallback_anchor = FlowRect::new(
        layout.left + BAR_INNER_INSET,
        (720.0 - BAR_MARGIN - layout.height).max(8.0),
        BTN_SIZE,
        BTN_SIZE,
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
    }

    impl EdgelessToolbarHost for ToolbarView {
        fn edgeless_present_icon() -> &'static [u8] {
            ui_tokens::icons::FRAME.svg.as_bytes()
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

        fn edgeless_select_tool(&mut self, _: EdgelessTool, _: &mut Window, _: &mut Context<Self>) {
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
            let width = f32::from(window.viewport_size().width);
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
                    width,
                    false,
                    &palette,
                    self.theme,
                    Locale::En,
                    cx,
                ))
                .child(build_zoom_controls(
                    1.0,
                    width,
                    true,
                    false,
                    ui::Direction::Ltr,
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

    #[test]
    fn creation_toolbar_wraps_tools_and_stacks_with_zoom_at_narrow_widths() {
        const TOOLS: [&str; TOOL_COUNT] = [
            "select",
            "hand",
            "note",
            "shape",
            "connector",
            "brush",
            "eraser",
            "text",
            "frame",
            "mindmap",
            "link",
            "present",
        ];
        for width in [160, 179, 180, 226, 239, 240, 320, 395, 396, 800] {
            let platform = HeadlessPlatform::new(width, 240, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let handle = app.update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ToolbarView {
                        theme: PlaygroundTheme::Light,
                        tool: EdgelessTool::Shape(ShapePreset::Rect),
                    })
                })
                .unwrap()
            });
            platform.windows()[0].request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let elements = &window.frame_snapshot().elements;
                        let bar = elements["chrome.edgeless_toolbar"].bounds;
                        let zoom = elements["chrome.edgeless_zoom"].bounds;
                        let shape = elements["chrome.edgeless_toolbar.shape_picker"].bounds;
                        for (index, tool) in TOOLS.into_iter().enumerate() {
                            let button = &elements[&format!("chrome.edgeless_toolbar.{tool}")];
                            let bounds = button.bounds;
                            assert!(button.interactive, "{width}: {tool}");
                            assert!(bounds.x >= 8.0, "{width}: {tool} at {bounds:?}");
                            assert!(
                                bounds.x + bounds.width <= width as f32 - 8.0,
                                "{width}: {tool} at {bounds:?}"
                            );
                            let per_row = match width {
                                368.. => 12,
                                210.. => 6,
                                _ => 4,
                            };
                            assert_eq!(
                                bounds.y,
                                bar.y + 4.0 + (index / per_row) as f32 * 30.0,
                                "{width}: {tool}"
                            );
                            if width >= 180 {
                                let full = if tool == "present" { 36.0 } else { 28.0 };
                                assert_eq!((bounds.width, bounds.height), (full, 28.0), "{width}");
                            }
                        }
                        if width <= 396 {
                            assert!(
                                zoom.y + zoom.height <= bar.y,
                                "{width}: zoom overlaps tools"
                            );
                            assert!(
                                shape.y + shape.height <= zoom.y,
                                "{width}: shape overlaps zoom"
                            );
                        } else {
                            assert!(zoom.x + zoom.width <= bar.x);
                            assert!(shape.y + shape.height <= bar.y);
                        }
                    })
                    .unwrap();
            });
        }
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
                    "chrome.edgeless_toolbar.hand",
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
            let platform = HeadlessPlatform::new(800, 240, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let win = app
                .update(|cx| {
                    cx.open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(|_| ToolbarView {
                            theme,
                            tool: EdgelessTool::Select,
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
        use ui_tokens::icons;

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

        let platform = HeadlessPlatform::new(800, 240, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ToolbarView {
                        theme: PlaygroundTheme::Light,
                        tool: EdgelessTool::Shape(ShapePreset::Rect),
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
}
