use blocksuite_playground_doc::read::ConnectorMode;
use ui::{
    AnyElement, Context, ElementId, MouseButton, SnapshotId, Stateful, canvas, div, prelude::*, px,
};

use super::{
    BAR_PAD, BAR_RADIUS, BTN_SIZE, EDGELESS_VIEWPORT_ID, EdgelessToolbarHost, IconPaint, Palette,
    active_pill_opacity,
};
use crate::{
    edgeless::{
        BRUSH_LINE_WIDTHS, EdgelessColor, EdgelessPropsKey, ShapePreset,
        defaults::{ConnectorProps, ShapeProps},
        element_toolbar::{DEFAULT_PALETTES, PaletteSwatch, color_value_matches_swatch},
    },
    i18n::{Key, Locale},
    overlays::anchored_tooltip_above,
    theme::PlaygroundTheme,
};

pub(super) const SHORT_PALETTE: [PaletteSwatch; 11] = [
    DEFAULT_PALETTES[9],
    DEFAULT_PALETTES[10],
    DEFAULT_PALETTES[11],
    DEFAULT_PALETTES[12],
    DEFAULT_PALETTES[13],
    DEFAULT_PALETTES[14],
    DEFAULT_PALETTES[15],
    DEFAULT_PALETTES[16],
    DEFAULT_PALETTES[25],
    DEFAULT_PALETTES[17],
    DEFAULT_PALETTES[8],
];

pub(super) fn panel(
    id: &'static str,
    snap_id: SnapshotId,
    content_width: f32,
    viewport_width: f32,
    bottom: f32,
    palette: &Palette,
) -> Stateful<ui::Div> {
    let width = content_width.min((viewport_width - 16.0).max(0.0));
    let left = ((viewport_width - width) * 0.5).max(8.0).round();
    let panel_bg = palette
        .theme
        .css_color("--affine-background-overlay-panel-color")
        .unwrap_or(palette.panel);
    div()
        .id(id)
        .absolute()
        .left(px(left))
        .bottom(px(bottom.round()))
        .w(px(width))
        .p(px(BAR_PAD))
        .rounded(px(BAR_RADIUS))
        .bg(panel_bg)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(px(2.0))
        .cursor_default()
        .snapshot(snap_id, Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")))
}

pub(in crate::edgeless) fn button(
    id: impl Into<ElementId>,
    label: &'static str,
    width: f32,
    active: bool,
    interactive: bool,
    palette: &Palette,
) -> Stateful<ui::Div> {
    let hover = palette.hover;
    let active_bg = palette.brand.opacity(active_pill_opacity(palette.theme));
    div()
        .id(id)
        .w(px(width))
        .h(px(BTN_SIZE))
        .flex_shrink(0.0)
        .rounded(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .when(active, |el| el.bg(active_bg))
        .when(interactive, |el| {
            el.cursor_pointer().hover(move |el| el.bg(hover))
        })
        .snapshot_text(label)
}

pub(in crate::edgeless) fn icon(name: &'static str, color: ui::Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| IconPaint::named(name).paint(bounds, color, window, cx),
    )
    .w(px(20.0))
    .h(px(20.0))
}

pub(super) fn shape_colors<V: EdgelessToolbarHost>(
    row: Stateful<ui::Div>,
    preset: ShapePreset,
    props: &ShapeProps,
    interactive: bool,
    palette: &Palette,
    theme: PlaygroundTheme,
    cx: &mut Context<V>,
) -> Stateful<ui::Div> {
    swatches(
        row.child(divider(palette)),
        "chrome.edgeless_toolbar.shape_picker",
        EdgelessPropsKey::Shape(preset),
        &props.fill_color,
        interactive,
        palette,
        theme,
        cx,
    )
}

fn divider(palette: &Palette) -> ui::Div {
    div().w(px(1.0)).h(px(24.0)).mx(px(6.0)).bg(palette.border)
}

pub(super) fn connector_mode_icon(mode: ConnectorMode) -> &'static str {
    match mode {
        ConnectorMode::Curve => ui_tokens::icons::CONNECTOR_CURVE.name,
        ConnectorMode::Orthogonal => ui_tokens::icons::CONNECTOR_ELBOW.name,
        ConnectorMode::Straight => ui_tokens::icons::CONNECTOR_STRAIGHT.name,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn connector_panel<V: EdgelessToolbarHost>(
    props: &ConnectorProps,
    viewport_width: f32,
    bottom: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    shadows: Vec<ui::BoxShadow>,
    locale: Locale,
    cx: &mut Context<V>,
) -> AnyElement {
    let parent = "chrome.edgeless_toolbar.connector_panel";
    let key = EdgelessPropsKey::Connector;
    let mut row = panel(
        "edgeless-connector-panel",
        ui::snap_id!("chrome.edgeless_toolbar.connector_panel"),
        548.0,
        viewport_width,
        bottom,
        palette,
    )
    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    if !shadows.is_empty() {
        row = row.shadow(shadows.into());
    }
    for (id, label, mode) in [
        (
            "curve",
            Key::EditorEdgelessConnectorCurve,
            ConnectorMode::Curve,
        ),
        (
            "elbow",
            Key::EditorEdgelessConnectorElbowed,
            ConnectorMode::Orthogonal,
        ),
        (
            "straight",
            Key::EditorEdgelessConnectorStraight,
            ConnectorMode::Straight,
        ),
    ] {
        let active = props.mode == mode;
        let color = if active { palette.brand } else { palette.icon };
        let tip = label.t(locale);
        let btn = button(id, tip, BTN_SIZE, active, true, palette)
            .snapshot(
                ui::snap_id!("chrome.edgeless_toolbar.connector_mode.{id}"),
                Some(ui::snap_id!("{parent}")),
            )
            .child(icon(connector_mode_icon(mode), color))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.edgeless_record_creation_props(
                    key,
                    serde_json::json!({ "mode": mode as u8 }),
                    cx,
                );
            }));
        row = row.child(anchored_tooltip_above(
            btn,
            tip,
            None,
            palette,
            ui::snap_id!("chrome.edgeless_toolbar.connector_mode.{id}.tooltip"),
            Some(ui::snap_id!("{parent}")),
        ));
    }
    row = row.child(divider(palette));
    for (i, width) in BRUSH_LINE_WIDTHS.into_iter().enumerate() {
        let active = props.stroke_width.get() == width;
        let color = if active { palette.brand } else { palette.icon };
        let diameter = px(4.0 + i as f32 * 2.0);
        row = row.child(
            button(
                ("connector-width", i),
                Key::EditorEdgelessToolbarLineWidth.t(locale),
                24.0,
                active,
                true,
                palette,
            )
            .snapshot(
                ui::snap_id!("chrome.edgeless_toolbar.connector_width.{width}"),
                Some(ui::snap_id!("{parent}")),
            )
            .snapshot_text(format_args!("{width}px"))
            .child(div().size(diameter).rounded(diameter / 2.0).bg(color))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.edgeless_record_creation_props(
                    key,
                    serde_json::json!({ "strokeWidth": width }),
                    cx,
                );
            })),
        );
    }
    swatches(
        row.child(divider(palette)),
        parent,
        key,
        &props.stroke,
        true,
        palette,
        theme,
        cx,
    )
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn swatches<V: EdgelessToolbarHost>(
    mut row: Stateful<ui::Div>,
    parent: &'static str,
    key: EdgelessPropsKey,
    current: &EdgelessColor,
    interactive: bool,
    palette: &Palette,
    theme: PlaygroundTheme,
    cx: &mut Context<V>,
) -> Stateful<ui::Div> {
    let is_shape = matches!(key, EdgelessPropsKey::Shape(_));
    let current = current.to_color_value();
    let color_id = if is_shape {
        "shape-color"
    } else {
        "connector-color"
    };
    for (i, swatch) in SHORT_PALETTE.into_iter().enumerate() {
        if !is_shape && swatch.is_transparent() {
            continue;
        }
        let selected = color_value_matches_swatch(&current, swatch, theme, false);
        let color = swatch.resolve_hsla(theme);
        let mut dot = div().size(px(16.0)).rounded(px(8.0)).bg(color);
        dot = if swatch.is_transparent() {
            dot.border_1().border_color(palette.border).child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().w(px(10.0)).h(px(1.0)).bg(palette.icon)),
            )
        } else {
            dot.border_1().border_color(if selected {
                palette.brand
            } else if theme == PlaygroundTheme::Dark && color.l < 0.25 {
                palette.text_primary.opacity(0.42)
            } else {
                palette.border
            })
        };
        row = row.child(
            button((color_id, i), swatch.key, 24.0, selected, interactive, palette)
                .snapshot(ui::snap_id!("{parent}.color.{}", swatch.key), Some(ui::snap_id!("{parent}")))
                .child(dot)
                .when(interactive, |item| {
                    item.on_click(cx.listener(move |this, _, _, cx| {
                        let wire = EdgelessColor::from(swatch.to_color_value());
                        let patch = if is_shape {
                            let filled = !swatch.is_transparent();
                            let stroke = if filled {
                                wire.clone()
                            } else {
                                EdgelessColor::single("#929292")
                            };
                            serde_json::json!({ "filled": filled, "fillColor": wire, "strokeColor": stroke })
                        } else {
                            serde_json::json!({ "stroke": wire })
                        };
                        this.edgeless_record_creation_props(key, patch, cx);
                    }))
                }),
        );
    }
    row
}
