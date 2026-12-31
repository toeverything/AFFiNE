//! Floating property toolbar (`Element Toolbar`) above selected Edgeless elements
//! (`Shape`, `Note`, `Connector`, `Brush`/`Highlighter`, `Text`, `Frame`, `Group`, `Mindmap`,
//! canvas media/embed blocks, and multi-select).

mod align_and_pickers;
mod bar_items;
mod color_popover;
mod floating_panel;
mod media_scale_field;
mod media_toolbar;
mod more_menu;
mod note_style_panel;
mod palettes;
mod placement;
mod popovers;
mod render;
mod selection_sync;
mod summary;
mod typography;
pub(super) mod widgets;

use super::is_registered_surface_card;
pub use media_toolbar::CanvasCardScale;
pub use more_menu::EdgelessMoreDocActions;
pub use palettes::{
    BRUSH_LINE_WIDTHS, DEFAULT_HIGHLIGHTER_LINE_WIDTH, DEFAULT_PALETTES, FONT_SIZE_LIST,
    HIGHLIGHTER_LINE_WIDTHS, NOTE_BACKGROUND_PALETTES, PaletteSwatch, SHAPE_TEXT_PALETTES,
    adjust_color_alpha, color_value_matches_swatch, is_neutral_shape_text_color,
    is_transparent_color, json_to_color_value, measure_surface_text_xywh, palette_for_slot,
    parse_custom_hex_color, shape_text_color_for_fill,
};
pub use render::build_edgeless_element_toolbar;
pub use selection_sync::sync_selection_from_snapshot;
pub use summary::summarize_element_toolbar;
pub use typography::{
    FontFaceOption, font_faces_for_family, is_font_style_supported, is_font_weight_supported,
};

use blocksuite_playground_doc::read::{
    ColorValue, ConnectorMode, EndpointStyle, MindmapLayoutType, MindmapStyle, StrokeStyle,
    TextAlign,
};
use ui::{Context, Hsla, Window};

use crate::i18n::Key;

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessAuthoringState, EdgelessCamera, ShapePreset, SpatialItemInfo,
    SpatialItemKind, WorldRect, note_border_radius, note_border_style, note_collapse, note_scale,
    note_shadow_type, parse_xywh, prop_bool, prop_f32, resolve_edgeless_color,
};

/// Note shadow style presets matching BlockSuite `blocks/note/src/configs/toolbar.ts`
/// and `edgeless-note-shadow-menu.ts` (6 presets including `Float`).
pub const NOTE_SHADOW_PRESETS: [(&str, Key, &str); 6] = [
    ("none", Key::EditorElementToolbarNoteShadowNoShadow, ""),
    (
        "box",
        Key::EditorElementToolbarNoteShadowDefault,
        "--affine-note-shadow-box",
    ),
    (
        "sticker",
        Key::EditorElementToolbarNoteShadowSticker,
        "--affine-note-shadow-sticker",
    ),
    (
        "paper",
        Key::EditorElementToolbarNoteShadowPaper,
        "--affine-note-shadow-paper",
    ),
    (
        "float",
        Key::EditorElementToolbarNoteShadowFloat,
        "--affine-note-shadow-float",
    ),
    (
        "film",
        Key::EditorElementToolbarNoteShadowFilm,
        "--affine-note-shadow-film",
    ),
];

/// Note border width presets matching BlockSuite `NOTE_BORDER_SIZE_OPTIONS`.
pub const NOTE_BORDER_SIZES: [f64; 6] = [2.0, 4.0, 6.0, 8.0, 10.0, 12.0];

/// Note corner radius presets matching BlockSuite `NOTE_CORNER_RADIUS_OPTIONS`.
pub const NOTE_CORNER_RADII: [(&str, f64); 6] = [
    ("None", 0.0),
    ("XS", 4.0),
    ("S", 8.0),
    ("M", 16.0),
    ("L", 24.0),
    ("XL", 32.0),
];

/// Note and canvas media scale presets matching BlockSuite `edgeless-note-scale-menu`.
pub const NOTE_SCALE_PRESETS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

/// Which color swatch picker sub-pill is currently open on the element toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementColorSlot {
    Fill,
    Stroke,
    Text,
}

/// Which secondary dropdown/sub-pill is currently open on the element toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementSubMenu {
    Align,
    ShapeType,
    ConnectorMode,
    ConnectorCaps,
    ConnectorEnd,
    RoughStyle,
    TextAlign,
    LineWidth,
    FontSize,
    FontFamily,
    FontWeight,
    NoteStyle,
    NoteShadow,
    NoteScale,
    MediaStyle,
    MediaView,
    MediaScale,
    MindmapStyle,
    MindmapLayout,
    More,
}

/// Multi-select alignment, distribution, and automatic layout operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignOp {
    Left,
    CenterH,
    Right,
    Top,
    CenterV,
    Bottom,
    DistributeH,
    DistributeV,
    AutoArrange,
    AutoResize,
}

/// Classification of a spatial media/embed block selected on the Edgeless canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceBlockKind {
    Image,
    Attachment,
    Bookmark,
    EmbedLinkedDoc,
    EmbedSyncedDoc,
    ExternalEmbed,
}

/// Summary of a single selected canvas media or embed block (`SpatialItemKind::SurfaceBlock`).
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceBlockToolbarSummary {
    pub block_id: String,
    pub kind: SurfaceBlockKind,
    pub url: Option<String>,
    pub title: String,
    pub caption: String,
    pub card_style: String,
    pub is_embed_view: bool,
    pub can_toggle_view: bool,
    pub can_download: bool,
    pub can_reload_link_preview: bool,
    pub scale_percent: Option<i32>,
    pub rotate_deg: f32,
}

/// Destination for a linked document opened from an Edgeless card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgelessDocOpenMode {
    ActiveView,
    SplitView,
    NewTab,
    CenterPeek,
}

/// Property mutation, sub-picker toggle, or common element action dispatched from
/// `chrome.edgeless_element_toolbar`.
#[derive(Clone, Debug, PartialEq)]
pub enum EdgelessElementAction {
    ToggleColorPicker(ElementColorSlot),
    ToggleSubMenu(ElementSubMenu),
    SetColor {
        slot: ElementColorSlot,
        color: ColorValue,
    },
    BeginCustomColorInput,
    ApplyCustomColor(ElementColorSlot),
    SetFillColor(String),
    SetStrokeColor(String),
    SetTextColor(String),
    SetTextAlign(TextAlign),
    SetStrokeStyle(StrokeStyle),
    SetStrokeWidth(f64),
    ToggleRoughStyle,
    SetRoughStyle(bool),
    SetFontSize(f64),
    SetFontFamily(&'static str),
    SetFontWeight(&'static str),
    SetItalic(bool),
    SetFontWeightAndStyle {
        weight: &'static str,
        italic: bool,
    },
    SetShapeType(ShapePreset),
    SetConnectorMode(ConnectorMode),
    SetConnectorFrontEndpoint(EndpointStyle),
    SetConnectorRearEndpoint(EndpointStyle),
    FlipConnectorDirection,
    AddConnectorLabel,
    AddText,
    DrawConnector,
    SetNoteShadow(String),
    SetNoteBorderStyle(StrokeStyle),
    SetNoteBorderSize(f64),
    SetNoteBorderRadius(f64),
    ToggleNoteAutoHeight,
    SetNoteScale(f64),
    ToggleNoteDisplayMode,
    SliceNoteAt(usize),
    InsertFrameIntoPage,
    InsertGroupIntoPage,
    WrapInFrame,
    ReleaseFromGroup,
    Rename,
    Group,
    Ungroup,
    Align(AlignOp),
    ToggleLock,
    SetMindmapLayout(MindmapLayoutType),
    SetMindmapStyle(MindmapStyle),
    ToggleMindmapCollapse,
    AddMindmapChild,
    AddMindmapSibling,
    BringToFront,
    BringForward,
    SendBackward,
    SendToBack,
    Copy,
    CopyElementLink,
    CopyAsMarkdown,
    CopyAsImage,
    OpenLinkedDoc(EdgelessDocOpenMode),
    TurnIntoLinkedDoc,
    CreateLinkedDoc,
    /// Scroll the rows of the `More` menu to this offset in pixels.
    ScrollMoreMenu(f32),
    GroupSection,
    Duplicate,
    Delete,
    MediaCaption,
    MediaToggleView,
    MediaSetCardStyle(String),
    MediaOpenLink,
    MediaCopyLink,
    MediaEditDescription,
    MediaReplace,
    MediaDownload,
    MediaRotateCw,
    MediaSetScale(f64),
    MediaReload,
    MediaInfo,
    HostAction(&'static str),
    SurfaceCardAction {
        block_id: String,
        flavour: String,
        action_id: String,
    },
}

/// Host callback for executing Edgeless element toolbar actions.
pub trait EdgelessElementToolbarHost: 'static + Sized {
    fn edgeless_element_action(
        &mut self,
        action: EdgelessElementAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
}

/// Summary of a selected Mindmap node (or root) for Mindmap toolbar controls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MindmapToolbarSummary {
    pub mindmap_id: String,
    pub node_id: String,
    pub layout_type: MindmapLayoutType,
    pub style: MindmapStyle,
    pub is_root: bool,
    pub has_children: bool,
    pub collapsed: bool,
}

/// Summarized capabilities and representative active values of the current Edgeless selection.
#[derive(Clone, Debug)]
pub struct ElementToolbarSummary {
    pub is_locked: bool,
    pub can_release_from_group: bool,
    pub can_wrap_frame: bool,
    pub can_group: bool,
    pub can_frame_section: bool,
    pub can_group_section: bool,
    pub can_copy_markdown: bool,
    pub can_align: bool,
    pub can_distribute: bool,
    pub can_draw_connector: bool,
    pub has_fill: bool,
    pub has_stroke: bool,
    pub stroke_is_text: bool,
    pub has_text_color: bool,
    pub has_text_align: bool,
    pub has_stroke_style: bool,
    pub has_stroke_width: bool,
    pub has_rough_style: bool,
    pub has_font_size: bool,
    pub has_shape_type: bool,
    pub has_connector_props: bool,
    pub shape_has_text: bool,
    pub connector_has_label: bool,
    pub can_add_text: bool,
    pub has_note_display: bool,
    pub has_note_shadow: bool,
    pub note_is_page_root: bool,
    pub has_frame_actions: bool,
    pub can_ungroup_frames: bool,
    pub has_group_actions: bool,
    pub is_highlighter_width: bool,
    pub is_note_fill: bool,
    pub is_shape_text: bool,
    pub mindmap: Option<MindmapToolbarSummary>,
    pub surface_block: Option<SurfaceBlockToolbarSummary>,
    pub fill_color: Hsla,
    pub stroke_color: Hsla,
    pub text_color: Hsla,
    pub fill_color_value: ColorValue,
    pub stroke_color_value: ColorValue,
    pub text_color_value: ColorValue,
    pub text_align: TextAlign,
    pub stroke_style: StrokeStyle,
    pub stroke_width: f64,
    pub scribbled: bool,
    pub font_size: f64,
    typography: Option<typography::ElementTypography>,
    pub shape_preset: ShapePreset,
    pub connector_mode: ConnectorMode,
    pub front_endpoint: EndpointStyle,
    pub rear_endpoint: EndpointStyle,
    pub note_in_page: bool,
    pub note_shadow: String,
    pub note_border_style: StrokeStyle,
    pub note_border_size: f64,
    pub note_border_radius: f64,
    pub note_auto_height: bool,
    pub note_scale: f32,
}

fn rough_style_icon(scribbled: bool) -> &'static str {
    if scribbled {
        ui_tokens::icons::STYLE_SCRIBBLE.name
    } else {
        ui_tokens::icons::STYLE_GENERAL.name
    }
}

fn connector_endpoint_icon(style: EndpointStyle, start: bool) -> &'static str {
    use ui_tokens::icons;

    match (style, start) {
        (EndpointStyle::None, _) => icons::START_POINT.name,
        (EndpointStyle::Arrow, true) => icons::START_POINT_ARROW.name,
        (EndpointStyle::Arrow, false) => icons::END_POINT_ARROW.name,
        (EndpointStyle::Triangle, true) => icons::START_POINT_TRIANGLE.name,
        (EndpointStyle::Triangle, false) => icons::END_POINT_TRIANGLE.name,
        (EndpointStyle::Circle, true) => icons::START_POINT_CIRCLE.name,
        (EndpointStyle::Circle, false) => icons::END_POINT_CIRCLE.name,
        (EndpointStyle::Diamond, true) => icons::START_POINT_DIAMOND.name,
        (EndpointStyle::Diamond, false) => icons::END_POINT_DIAMOND.name,
    }
}

pub(super) fn find_mindmap_for_node(
    snapshot: &blocksuite_playground_doc::read::PageSnapshot,
    node_id: &str,
) -> Option<MindmapToolbarSummary> {
    use blocksuite_playground_doc::read::{BlockContent, SurfaceElementKind};
    let root = snapshot.root.as_ref()?;
    for node in root.walk() {
        let BlockContent::Surface { elements, .. } = &node.content else {
            continue;
        };
        for el in elements {
            let SurfaceElementKind::Mindmap(mm) = &el.kind else {
                continue;
            };
            if let Some(detail) = mm.nodes.get(node_id) {
                return Some(MindmapToolbarSummary {
                    mindmap_id: el.id.clone(),
                    node_id: node_id.to_string(),
                    layout_type: mm.layout_type,
                    style: mm.style,
                    is_root: detail
                        .parent
                        .as_deref()
                        .is_none_or(|p| !mm.nodes.contains_key(p)),
                    has_children: mm
                        .nodes
                        .values()
                        .any(|d| d.parent.as_deref() == Some(node_id)),
                    collapsed: detail.collapsed,
                });
            }
        }
    }
    None
}

pub(super) fn resolve_multi_targets<'a>(
    snapshot: &'a blocksuite_playground_doc::read::PageSnapshot,
    items: &[&SpatialItemInfo],
) -> (
    Vec<Option<&'a blocksuite_playground_doc::read::BlockNode>>,
    Vec<Option<&'a blocksuite_playground_doc::read::SurfaceElement>>,
) {
    use blocksuite_playground_doc::read::{BlockContent, BlockNode};
    let (mut blocks, mut surface_els) = (vec![None; items.len()], vec![None; items.len()]);
    let (mut block_idx, mut surface_idx) = (
        std::collections::HashMap::new(),
        std::collections::HashMap::new(),
    );
    for (i, item) in items.iter().enumerate() {
        let map = if item.kind.is_block() {
            &mut block_idx
        } else {
            &mut surface_idx
        };
        map.insert(item.id.as_str(), i);
    }
    let (mut rem_blocks, mut rem_surface) = (block_idx.len(), surface_idx.len());
    for node in snapshot.root.iter().flat_map(BlockNode::walk) {
        if rem_blocks > 0
            && let Some(&i) = block_idx.get(node.id.as_str())
            && blocks[i].is_none()
        {
            blocks[i] = Some(node);
            rem_blocks -= 1;
        }
        if rem_surface > 0
            && let BlockContent::Surface { elements, .. } = &node.content
        {
            for el in elements {
                if let Some(&i) = surface_idx.get(el.id.as_str())
                    && surface_els[i].is_none()
                {
                    surface_els[i] = Some(el);
                    rem_surface -= 1;
                    if rem_surface == 0 {
                        break;
                    }
                }
            }
        }
        if rem_blocks == 0 && rem_surface == 0 {
            return (blocks, surface_els);
        }
    }
    if rem_blocks > 0 {
        for node in snapshot.detached.iter().flat_map(BlockNode::walk) {
            if let Some(&i) = block_idx.get(node.id.as_str())
                && blocks[i].is_none()
            {
                blocks[i] = Some(node);
                rem_blocks -= 1;
                if rem_blocks == 0 {
                    break;
                }
            }
        }
    }
    (blocks, surface_els)
}

pub(super) fn take_first_color_val(
    got: &mut bool,
    out_rgba: &mut Option<Hsla>,
    out_val: &mut Option<ColorValue>,
    theme: crate::theme::PlaygroundTheme,
    val: &ColorValue,
    override_val: Option<ColorValue>,
    opaque_alpha: bool,
) {
    if *got {
        return;
    }
    if let Some(mut c) = theme.resolve_color_value(val) {
        if opaque_alpha && c.a > 0.0 {
            c.a = 1.0;
        }
        *out_rgba = Some(c);
    }
    *out_val = Some(override_val.unwrap_or_else(|| val.clone()));
    *got = true;
}

/// Outer world AABB used to anchor the element toolbar when a Mindmap root or branch parent
/// is selected so the floating strip clears visible branch children instead of spanning over them.
pub(super) fn mindmap_toolbar_anchor_world_aabb(
    snapshot: &blocksuite_playground_doc::read::PageSnapshot,
    authoring: &EdgelessAuthoringState,
    mm: &MindmapToolbarSummary,
    sel_box: crate::edgeless::WorldRect,
) -> crate::edgeless::WorldRect {
    use blocksuite_playground_doc::read::{BlockContent, SurfaceElementKind};
    use std::collections::{HashMap, HashSet};

    if !mm.is_root && !mm.has_children {
        return sel_box;
    }
    let Some(surface_mm) = snapshot
        .root
        .iter()
        .flat_map(|r| r.walk())
        .find_map(|node| {
            let BlockContent::Surface { elements, .. } = &node.content else {
                return None;
            };
            elements.iter().find_map(|el| match &el.kind {
                SurfaceElementKind::Mindmap(m) if el.id == mm.mindmap_id => Some(m),
                _ => None,
            })
        })
    else {
        return sel_box;
    };

    let visible_ids: HashSet<&str> = if mm.is_root {
        let hidden = crate::surface::collapsed_descendant_ids(surface_mm);
        surface_mm
            .nodes
            .keys()
            .filter(|id| !hidden.contains(id.as_str()))
            .map(String::as_str)
            .collect()
    } else {
        let mut by_parent: HashMap<&str, Vec<&str>> = HashMap::new();
        for (id, detail) in &surface_mm.nodes {
            if let Some(parent) = detail.parent.as_deref() {
                by_parent.entry(parent).or_default().push(id.as_str());
            }
        }
        let mut ids = HashSet::from([mm.node_id.as_str()]);
        let mut stack = vec![mm.node_id.as_str()];
        while let Some(cur) = stack.pop() {
            if surface_mm
                .nodes
                .get(cur)
                .is_some_and(|detail| detail.collapsed)
            {
                continue;
            }
            for &child in by_parent.get(cur).into_iter().flatten() {
                if ids.insert(child) {
                    stack.push(child);
                }
            }
        }
        ids
    };

    authoring
        .world_aabb_for_ids(|id| authoring.selection.contains(id) || visible_ids.contains(id))
        .unwrap_or(sel_box)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{block_flow::FlowRect, theme::PlaygroundTheme};
    use ui::{
        Application, HeadlessPlatform, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput,
        Render, div, point, prelude::*, px,
    };

    fn connector_summary(front: EndpointStyle, rear: EndpointStyle) -> ElementToolbarSummary {
        let palette = PlaygroundTheme::Light.palette();
        ElementToolbarSummary {
            is_locked: false,
            can_release_from_group: false,
            can_wrap_frame: false,
            can_group: false,
            can_frame_section: false,
            can_group_section: false,
            can_copy_markdown: false,
            can_align: false,
            can_distribute: false,
            can_draw_connector: false,
            has_fill: false,
            has_stroke: true,
            stroke_is_text: false,
            has_text_color: false,
            has_text_align: false,
            has_stroke_style: true,
            has_stroke_width: true,
            has_rough_style: true,
            has_font_size: false,
            has_shape_type: false,
            has_connector_props: true,
            shape_has_text: false,
            connector_has_label: false,
            can_add_text: true,
            has_note_display: false,
            has_note_shadow: false,
            note_is_page_root: false,
            has_frame_actions: false,
            can_ungroup_frames: false,
            has_group_actions: false,
            is_highlighter_width: false,
            is_note_fill: false,
            is_shape_text: false,
            mindmap: None,
            surface_block: None,
            fill_color: palette.panel,
            stroke_color: palette.icon,
            text_color: palette.text_primary,
            fill_color_value: ColorValue::Single("transparent".into()),
            stroke_color_value: ColorValue::Single("#000000".into()),
            text_color_value: ColorValue::Single("#000000".into()),
            text_align: TextAlign::Center,
            stroke_style: StrokeStyle::Solid,
            stroke_width: 2.0,
            scribbled: false,
            font_size: 16.0,
            typography: None,
            shape_preset: ShapePreset::Rect,
            connector_mode: ConnectorMode::Orthogonal,
            front_endpoint: front,
            rear_endpoint: rear,
            note_in_page: false,
            note_shadow: String::new(),
            note_border_style: StrokeStyle::Solid,
            note_border_size: 2.0,
            note_border_radius: 8.0,
            note_auto_height: true,
            note_scale: 1.0,
        }
    }

    struct ConnectorEndpointMenuView {
        menu: ElementSubMenu,
        summary: ElementToolbarSummary,
        actions: Vec<EdgelessElementAction>,
    }

    impl EdgelessElementToolbarHost for ConnectorEndpointMenuView {
        fn edgeless_element_action(
            &mut self,
            action: EdgelessElementAction,
            _: &mut Window,
            _: &mut Context<Self>,
        ) {
            self.actions.push(action);
        }
    }

    impl Render for ConnectorEndpointMenuView {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = PlaygroundTheme::Light;
            let palette = theme.palette();
            let trigger = FlowRect::new(140.0, 120.0, 28.0, 28.0);
            let pill = popovers::build_sub_menu_pill(
                self.menu,
                &self.summary,
                EdgelessMoreDocActions::default(),
                false,
                trigger,
                400.0,
                220.0,
                (220.0, None, None),
                false,
                &palette,
                theme,
                crate::i18n::Locale::En,
                window,
                cx,
            )
            .map(|(el, _)| el);
            div().size_full().bg(palette.panel).children(pill)
        }
    }

    #[test]
    fn connector_endpoint_icons_match_official_start_and_end_tokens() {
        use ui_tokens::icons;

        for (style, start, expected) in [
            (EndpointStyle::None, true, icons::START_POINT),
            (EndpointStyle::None, false, icons::START_POINT),
            (EndpointStyle::Arrow, true, icons::START_POINT_ARROW),
            (EndpointStyle::Arrow, false, icons::END_POINT_ARROW),
            (EndpointStyle::Triangle, true, icons::START_POINT_TRIANGLE),
            (EndpointStyle::Triangle, false, icons::END_POINT_TRIANGLE),
            (EndpointStyle::Circle, true, icons::START_POINT_CIRCLE),
            (EndpointStyle::Circle, false, icons::END_POINT_CIRCLE),
            (EndpointStyle::Diamond, true, icons::START_POINT_DIAMOND),
            (EndpointStyle::Diamond, false, icons::END_POINT_DIAMOND),
        ] {
            let name = connector_endpoint_icon(style, start);
            assert_eq!(name, expected.name, "{style:?} start={start}");
            assert_eq!(
                icons::icon_by_name(name),
                Some(&expected),
                "{style:?} start={start}"
            );
        }

        for (scribbled, expected) in [(false, icons::STYLE_GENERAL), (true, icons::STYLE_SCRIBBLE)]
        {
            let name = rough_style_icon(scribbled);
            assert_eq!(name, expected.name, "scribbled={scribbled}");
            assert_eq!(
                icons::icon_by_name(name),
                Some(&expected),
                "scribbled={scribbled}"
            );
        }
    }

    #[test]
    fn rough_style_submenu_renders_official_icons_and_dispatches_selection() {
        let platform = HeadlessPlatform::new(400, 220, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ConnectorEndpointMenuView {
                        menu: ElementSubMenu::RoughStyle,
                        summary: connector_summary(EndpointStyle::None, EndpointStyle::Arrow),
                        actions: Vec::new(),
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

        let mut prev_x = f32::NEG_INFINITY;
        for id in ["general", "scribbled"] {
            let key = format!("chrome.edgeless_element_toolbar.sub.{id}");
            let bounds = snapshot.elements[&key].bounds;
            assert!(bounds.x > prev_x, "rough style item {id} out of order");
            prev_x = bounds.x;

            let crop = image::imageops::crop_imm(
                &image,
                bounds.x as u32,
                bounds.y as u32,
                bounds.width as u32,
                bounds.height as u32,
            )
            .to_image();
            let bg = *crop.get_pixel(0, 0);
            let ink = crop.pixels().filter(|px| **px != bg).count();
            assert!(
                ink >= 8,
                "rough style item {id} must render visible official icon pixels, got {ink}"
            );

            let pos = point(
                px(bounds.x + bounds.width * 0.5),
                px(bounds.y + bounds.height * 0.5),
            );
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
            platform.run_until_parked();
        }

        let recorded = app
            .update(|cx| win.update(cx, |view, _, _| view.actions.clone()))
            .unwrap();
        assert_eq!(
            recorded,
            vec![
                EdgelessElementAction::SetRoughStyle(false),
                EdgelessElementAction::SetRoughStyle(true),
            ]
        );
    }

    #[test]
    fn connector_endpoint_submenus_mirror_rear_order_and_dispatch_matching_styles() {
        let cases: [(
            ElementSubMenu,
            [(&str, EndpointStyle, EdgelessElementAction); 5],
        ); 2] = [
            (
                ElementSubMenu::ConnectorCaps,
                [
                    (
                        "none",
                        EndpointStyle::None,
                        EdgelessElementAction::SetConnectorFrontEndpoint(EndpointStyle::None),
                    ),
                    (
                        "arrow",
                        EndpointStyle::Arrow,
                        EdgelessElementAction::SetConnectorFrontEndpoint(EndpointStyle::Arrow),
                    ),
                    (
                        "triangle",
                        EndpointStyle::Triangle,
                        EdgelessElementAction::SetConnectorFrontEndpoint(EndpointStyle::Triangle),
                    ),
                    (
                        "circle",
                        EndpointStyle::Circle,
                        EdgelessElementAction::SetConnectorFrontEndpoint(EndpointStyle::Circle),
                    ),
                    (
                        "diamond",
                        EndpointStyle::Diamond,
                        EdgelessElementAction::SetConnectorFrontEndpoint(EndpointStyle::Diamond),
                    ),
                ],
            ),
            (
                ElementSubMenu::ConnectorEnd,
                [
                    (
                        "diamond",
                        EndpointStyle::Diamond,
                        EdgelessElementAction::SetConnectorRearEndpoint(EndpointStyle::Diamond),
                    ),
                    (
                        "circle",
                        EndpointStyle::Circle,
                        EdgelessElementAction::SetConnectorRearEndpoint(EndpointStyle::Circle),
                    ),
                    (
                        "triangle",
                        EndpointStyle::Triangle,
                        EdgelessElementAction::SetConnectorRearEndpoint(EndpointStyle::Triangle),
                    ),
                    (
                        "arrow",
                        EndpointStyle::Arrow,
                        EdgelessElementAction::SetConnectorRearEndpoint(EndpointStyle::Arrow),
                    ),
                    (
                        "none",
                        EndpointStyle::None,
                        EdgelessElementAction::SetConnectorRearEndpoint(EndpointStyle::None),
                    ),
                ],
            ),
        ];

        for (menu, expected_order) in cases {
            let platform = HeadlessPlatform::new(400, 220, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let win = app
                .update(|cx| {
                    cx.open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(|_| ConnectorEndpointMenuView {
                            menu,
                            summary: connector_summary(EndpointStyle::None, EndpointStyle::Arrow),
                            actions: Vec::new(),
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

            let mut prev_x = f32::NEG_INFINITY;
            let mut expected_actions = Vec::new();
            for (id, style, expected_action) in expected_order {
                let key = format!("chrome.edgeless_element_toolbar.sub.{id}");
                let bounds = snapshot.elements[&key].bounds;
                assert!(
                    bounds.x > prev_x,
                    "{menu:?}: {id} ({style:?}) expected right of previous button ({prev_x}), got {}",
                    bounds.x
                );
                prev_x = bounds.x;

                let crop = image::imageops::crop_imm(
                    &image,
                    bounds.x as u32,
                    bounds.y as u32,
                    bounds.width as u32,
                    bounds.height as u32,
                )
                .to_image();
                let bg = *crop.get_pixel(0, 0);
                let ink = crop.pixels().filter(|px| **px != bg).count();
                assert!(
                    ink >= 8,
                    "{menu:?}: {id} must render visible official endpoint icon pixels, got {ink}"
                );

                let pos = point(
                    px(bounds.x + bounds.width * 0.5),
                    px(bounds.y + bounds.height * 0.5),
                );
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
                platform.run_until_parked();
                expected_actions.push(expected_action);
            }

            let recorded = app
                .update(|cx| win.update(cx, |view, _, _| view.actions.clone()))
                .unwrap();
            assert_eq!(
                recorded, expected_actions,
                "{menu:?} click dispatch mismatch"
            );
        }
    }
}
