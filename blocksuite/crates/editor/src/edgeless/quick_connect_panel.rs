//! Screen-space quick-connect choices and their world-space target previews.

use std::collections::BTreeMap;

use blocksuite_playground_doc::read::{RichText, SurfaceElement};
use ui::{
    AnyElement, Bounds, FontWeight, ScaledPixels, TransformationMatrix, Window, canvas, div, point,
    prelude::*, px, size,
};
use ui_tokens::icons;

use crate::{
    i18n::{Key, Locale},
    surface::{layout_surface, paint_surface_transformed},
    theme::{FONT_SANS, IconPaint, PlaygroundTheme},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessCamera, EdgelessDefaults, QuickConnectDirection, ShapePreset,
    WorldRect, point_in_rotated_rect,
};

const WIDTH: f32 = 136.0;
const HEIGHT: f32 = 108.0;
const CELL: f32 = 24.0;
const GAP: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoCompleteChoice {
    Target(AutoCompleteTarget),
    Same,
}

impl AutoCompleteChoice {
    const ALL: [Self; 9] = [
        Self::Target(AutoCompleteTarget::Shape(ShapePreset::Rect)),
        Self::Target(AutoCompleteTarget::Shape(ShapePreset::Ellipse)),
        Self::Target(AutoCompleteTarget::Shape(ShapePreset::Diamond)),
        Self::Target(AutoCompleteTarget::Shape(ShapePreset::Triangle)),
        Self::Target(AutoCompleteTarget::Shape(ShapePreset::RoundedRect)),
        Self::Target(AutoCompleteTarget::Text),
        Self::Target(AutoCompleteTarget::Note),
        Self::Target(AutoCompleteTarget::Frame),
        Self::Same,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::Target(target) => target.id(),
            Self::Same => "same",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoCompleteTarget {
    Shape(ShapePreset),
    Text,
    Note,
    Frame,
}

impl AutoCompleteTarget {
    fn id(self) -> &'static str {
        match self {
            Self::Shape(ShapePreset::Rect) => "square",
            Self::Shape(ShapePreset::Ellipse) => "ellipse",
            Self::Shape(ShapePreset::Diamond) => "diamond",
            Self::Shape(ShapePreset::Triangle) => "triangle",
            Self::Shape(ShapePreset::RoundedRect) => "rounded_rectangle",
            Self::Text => "text",
            Self::Note => "note",
            Self::Frame => "frame",
        }
    }

    fn key(self) -> Key {
        match self {
            Self::Shape(ShapePreset::Rect) => Key::EditorEdgelessToolbarShapeSquare,
            Self::Shape(ShapePreset::Ellipse) => Key::EditorEdgelessToolbarShapeEllipse,
            Self::Shape(ShapePreset::Diamond) => Key::EditorEdgelessToolbarShapeDiamond,
            Self::Shape(ShapePreset::Triangle) => Key::EditorEdgelessToolbarShapeTriangle,
            Self::Shape(ShapePreset::RoundedRect) => {
                Key::EditorEdgelessToolbarShapeRoundedRectangle
            }
            Self::Text => Key::EditorEdgelessToolbarToolText,
            Self::Note => Key::EditorEdgelessToolbarToolNote,
            Self::Frame => Key::EditorEdgelessToolbarToolFrame,
        }
    }

    fn icon(self, scribbled: bool) -> IconPaint {
        use ShapePreset::*;
        let def = match self {
            Self::Shape(Rect) if scribbled => &icons::SCRIBBLED_SQUARE,
            Self::Shape(Ellipse) if scribbled => &icons::SCRIBBLED_ELLIPSE,
            Self::Shape(Diamond) if scribbled => &icons::SCRIBBLED_DIAMOND,
            Self::Shape(Triangle) if scribbled => &icons::SCRIBBLED_TRIANGLE,
            Self::Shape(RoundedRect) if scribbled => &icons::SCRIBBLED_ROUNDED_RECTANGLE,
            Self::Shape(Rect) => &icons::SQUARE,
            Self::Shape(Ellipse) => &icons::ELLIPSE,
            Self::Shape(Diamond) => &icons::DIAMOND,
            Self::Shape(Triangle) => &icons::TRIANGLE,
            Self::Shape(RoundedRect) => &icons::ROUNDED_RECTANGLE,
            Self::Text => &icons::FONT,
            Self::Note => &icons::PAGE,
            Self::Frame => &icons::FRAME,
        };
        IconPaint::from_def(def)
    }
}

#[derive(Clone, Debug)]
pub struct AutoCompletePanel {
    pub source_id: String,
    pub surface_id: String,
    pub connector_id: String,
    pub source_shape: ShapePreset,
    pub source_scribbled: bool,
    pub source_size: (f32, f32),
    pub drop: (f32, f32),
    pub direction: QuickConnectDirection,
    pub hover: Option<AutoCompleteChoice>,
    pub pressed: Option<AutoCompleteChoice>,
}

impl AutoCompletePanel {
    pub fn resolved(&self, choice: AutoCompleteChoice) -> AutoCompleteTarget {
        match choice {
            AutoCompleteChoice::Target(target) => target,
            AutoCompleteChoice::Same => AutoCompleteTarget::Shape(self.source_shape),
        }
    }

    fn target_rect(&self, w: f32, h: f32) -> WorldRect {
        use QuickConnectDirection::*;
        let (x, y) = self.drop;
        match self.direction {
            East => WorldRect::new(x, y - h / 2.0, w, h),
            West => WorldRect::new(x - w, y - h / 2.0, w, h),
            South => WorldRect::new(x - w / 2.0, y, w, h),
            North => WorldRect::new(x - w / 2.0, y - h, w, h),
        }
    }

    pub fn preview_rect(&self, choice: AutoCompleteTarget) -> WorldRect {
        let (w, h) = self.source_size;
        let (w, h) = match choice {
            AutoCompleteTarget::Shape(_) => (w, h),
            AutoCompleteTarget::Text => (116.0, 24.0),
            AutoCompleteTarget::Note => (
                blocksuite_playground_doc::schema::DEFAULT_NOTE_WIDTH as f32,
                110.0,
            ),
            AutoCompleteTarget::Frame => (h / 0.75, h),
        };
        self.target_rect(w, h)
    }

    fn screen_rect(&self, camera: EdgelessCamera, viewport: (f32, f32)) -> WorldRect {
        let anchor = self.target_rect(WIDTH / camera.zoom, HEIGHT / camera.zoom);
        let screen =
            camera.world_to_screen(point(px(anchor.x), px(anchor.y)), point(px(0.0), px(0.0)));
        let (w, h) = viewport;
        let x = f32::from(screen.x).clamp(20.0, (w - 20.0 - WIDTH).max(20.0));
        let y = f32::from(screen.y).clamp(20.0, (h - 20.0 - HEIGHT).max(20.0));
        WorldRect::new(x, y, WIDTH, HEIGHT)
    }

    fn choice_rect(rect: WorldRect, index: usize) -> WorldRect {
        if index == Self::SAME_INDEX {
            return WorldRect::new(rect.x + GAP, rect.y + 72.0, 120.0, 28.0);
        }
        WorldRect::new(
            rect.x + GAP + (index % 4) as f32 * (CELL + GAP),
            rect.y + GAP + (index / 4) as f32 * (CELL + GAP),
            CELL,
            CELL,
        )
    }

    const SAME_INDEX: usize = AutoCompleteChoice::ALL.len() - 1;

    pub fn hit(
        &self,
        position: (f32, f32),
        camera: EdgelessCamera,
        viewport: (f32, f32),
    ) -> (bool, Option<AutoCompleteChoice>) {
        let rect = self.screen_rect(camera, viewport);
        let (x, y) = position;
        let contains = |rect| point_in_rotated_rect(x, y, rect, 0.0);
        (
            contains(rect),
            AutoCompleteChoice::ALL
                .iter()
                .enumerate()
                .find_map(|(i, &choice)| contains(Self::choice_rect(rect, i)).then_some(choice)),
        )
    }
}

fn screen_target(rect: WorldRect, camera: EdgelessCamera) -> WorldRect {
    let p = camera.world_to_screen(point(px(rect.x), px(rect.y)), point(px(0.0), px(0.0)));
    WorldRect::new(
        p.x.into(),
        p.y.into(),
        rect.w * camera.zoom,
        rect.h * camera.zoom,
    )
}

fn ghost(
    panel: &AutoCompletePanel,
    choice: AutoCompleteChoice,
    defaults: &EdgelessDefaults,
    camera: EdgelessCamera,
    viewport: (f32, f32),
    locale: Locale,
    theme: PlaygroundTheme,
    window: &Window,
) -> AnyElement {
    let choice = panel.resolved(choice);
    let world = panel.preview_rect(choice);
    let rect = screen_target(world, camera);
    let palette = theme.palette();
    let marker = "edgeless.auto_complete.panel.ghost";
    let outline = div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .snapshot(
            ui::snap_id!("{marker}"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        );
    let label = |key: Key, color| {
        div()
            .text_size(px(15.0 * camera.zoom))
            .text_color(color)
            .child(key.t(locale))
    };
    match choice {
        AutoCompleteTarget::Shape(preset) => {
            let mut props = defaults.group_json(super::EdgelessPropsKey::Shape(preset));
            props["xywh"] = serde_json::json!([world.x, world.y, world.w, world.h]);
            props["type"] = "shape".into();
            props["shapeType"] = (if preset == ShapePreset::RoundedRect {
                "rect"
            } else {
                preset.as_spec_str()
            })
            .into();
            props["seed"] = 666.into();
            props["strokeStyle"] = "solid".into();
            let element =
                SurfaceElement::from_properties(marker.into(), props, RichText::default());
            let layout = layout_surface(&[element], &BTreeMap::new(), theme, window);
            let paint = canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    let matrix = TransformationMatrix::unit()
                        .translate(point(
                            ScaledPixels(f32::from(bounds.origin.x) - camera.pan_x * camera.zoom),
                            ScaledPixels(f32::from(bounds.origin.y) - camera.pan_y * camera.zoom),
                        ))
                        .scale(size(camera.zoom, camera.zoom));
                    let viewport = Bounds::new(bounds.origin, size(px(viewport.0), px(viewport.1)));
                    window.with_element_opacity(Some(0.4), |window| {
                        paint_surface_transformed(&layout, None, matrix, viewport, window, cx);
                    });
                },
            )
            .absolute()
            .inset_0();
            div()
                .absolute()
                .inset_0()
                .child(paint)
                .child(outline)
                .into_any_element()
        }
        AutoCompleteTarget::Text => outline
            .border_1()
            .border_color(ui::rgb(0x1e96eb))
            .flex()
            .items_center()
            .justify_center()
            .opacity(0.4)
            .child(label(
                Key::EditorEdgelessAutoCompleteTextPlaceholder,
                ui::rgb(0xc0bfc1).into(),
            ))
            .into_any_element(),
        AutoCompleteTarget::Note => outline
            .rounded(px(8.0 * camera.zoom))
            .border(px(2.0 * camera.zoom))
            .border_color(ui::black().opacity(0.1))
            .bg(theme
                .resolve_color_value(&defaults.note.background.to_color_value())
                .unwrap_or(palette.background))
            .pl(px(24.0 * camera.zoom))
            .flex()
            .items_center()
            .opacity(0.4)
            .child(label(
                Key::EditorEdgelessAutoCompleteNotePlaceholder,
                ui::black(),
            ))
            .into_any_element(),
        AutoCompleteTarget::Frame => {
            let scale = camera.zoom;
            let frame_color = theme.css_var("--affine-black-30").unwrap_or(palette.border);
            outline
                .rounded(px(8.0 * scale))
                .border(px(2.0 * scale))
                .border_color(frame_color.opacity(0.4))
                .child(
                    div()
                        .absolute()
                        .top(px(-40.0 * scale))
                        .left_0()
                        .w(px(72.0 * scale))
                        .h(px(30.0 * scale))
                        .rounded(px(4.0 * scale))
                        .bg(ui::black().opacity(0.32))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(14.0 * scale))
                        .text_color(ui::white())
                        .child(Key::EditorEdgelessToolbarToolFrame.t(locale)),
                )
                .into_any_element()
        }
    }
}

pub(super) fn build_auto_complete_panel(
    panel: &AutoCompletePanel,
    defaults: &EdgelessDefaults,
    camera: EdgelessCamera,
    viewport: (f32, f32),
    locale: Locale,
    theme: PlaygroundTheme,
    window: &Window,
) -> Vec<AnyElement> {
    let mut elements = Vec::new();
    if let Some(choice) = panel.hover {
        elements.push(ghost(
            panel, choice, defaults, camera, viewport, locale, theme, window,
        ));
    }
    let palette = theme.palette();
    let rect = panel.screen_rect(camera, viewport);
    let id = "edgeless.auto_complete.panel";
    let mut menu = div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(WIDTH))
        .h(px(HEIGHT))
        .bg(theme
            .css_var("--affine-background-overlay-panel-color")
            .unwrap_or(palette.panel))
        .rounded(px(8.0))
        .shadow(theme.shadows("--affine-shadow-2").into())
        .font_family(FONT_SANS)
        .text_color(palette.text_primary)
        .snapshot(
            ui::snap_id!("{id}"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        );
    for (i, choice) in AutoCompleteChoice::ALL.into_iter().enumerate() {
        let item = AutoCompletePanel::choice_rect(rect, i);
        let mut row = div()
            .absolute()
            .left(px(item.x - rect.x))
            .top(px(item.y - rect.y))
            .w(px(item.w))
            .h(px(item.h))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .snapshot(
                ui::snap_id!("{id}.{}", choice.id()),
                Some(ui::snap_id!("{id}")),
            );
        if let AutoCompleteChoice::Target(target) = choice {
            let icon = target.icon(panel.source_scribbled);
            let color = palette.icon;
            row = row.rounded(px(4.0)).child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        icon.paint(bounds, color, window, cx);
                    },
                )
                .w(px(20.0))
                .h(px(20.0)),
            );
        } else {
            row = row
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.border)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .child(Key::EditorEdgelessAutoCompleteSameObject.t(locale));
        }
        if panel.hover == Some(choice) {
            row = row.bg(palette.hover);
        }
        let tooltip_key = match (choice, panel.source_shape) {
            (AutoCompleteChoice::Same, ShapePreset::Rect) => {
                Key::EditorEdgelessAutoCompleteRectTooltip
            }
            (AutoCompleteChoice::Same, ShapePreset::RoundedRect) => {
                Key::EditorEdgelessAutoCompleteRoundedRectTooltip
            }
            _ => panel.resolved(choice).key(),
        };
        menu = menu.child(super::element_toolbar::widgets::attach_tooltip(
            row.id((id, i)),
            tooltip_key.t(locale),
            &palette,
        ));
    }
    elements.push(menu.into_any_element());
    elements
}
