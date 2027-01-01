use serde_json::Value as JsonValue;

use blocksuite_playground_doc::read::{
    BlockContent, ColorValue, ConnectorMode, EndpointStyle, NoteDisplayMode, PageSnapshot,
    ShapeStyle, ShapeType, StrokeStyle, SurfaceElementKind, TextAlign,
};

use crate::theme::{Palette, PlaygroundTheme};

use super::{
    EdgelessAuthoringState, ElementToolbarSummary, ShapePreset, SpatialItemInfo, SpatialItemKind,
    SurfaceBlockToolbarSummary, find_mindmap_for_node, json_to_color_value, note_border_radius,
    note_border_style, note_collapse, note_scale, note_shadow_type, prop_bool,
    resolve_edgeless_color, resolve_multi_targets, take_first_color_val,
    typography::ElementTypography,
};

fn shape_preset_from_read(shape_type: ShapeType, radius: f64) -> ShapePreset {
    match shape_type {
        ShapeType::Ellipse => ShapePreset::Ellipse,
        ShapeType::Diamond => ShapePreset::Diamond,
        ShapeType::Triangle => ShapePreset::Triangle,
        ShapeType::Rect if radius > 0.01 => ShapePreset::RoundedRect,
        ShapeType::Rect => ShapePreset::Rect,
    }
}

/// Inspect the current Edgeless selection and summarize which toolbar controls apply.
pub fn summarize_element_toolbar(
    snapshot: &PageSnapshot,
    authoring: &EdgelessAuthoringState,
    theme: PlaygroundTheme,
    palette: &Palette,
    can_download_blob: impl Fn(&str) -> bool,
) -> Option<ElementToolbarSummary> {
    if authoring.selection.is_empty() {
        return None;
    }
    let single_slot;
    let multi_items: Vec<&SpatialItemInfo>;
    let selected_items: &[&SpatialItemInfo] = if authoring.selection.len() == 1 {
        let item = authoring
            .painted_items
            .iter()
            .find(|i| authoring.selection.contains(&i.id))?;
        single_slot = [item];
        &single_slot
    } else {
        multi_items = authoring
            .painted_items
            .iter()
            .filter(|i| authoring.selection.contains(&i.id))
            .collect();
        if multi_items.is_empty() {
            return None;
        }
        &multi_items
    };

    let selected_count = selected_items.len();
    let selection_kind = selected_items[0].kind;
    let mixed_kinds = selected_items
        .iter()
        .any(|item| item.kind != selection_kind);
    let mut is_locked = false;
    let non_frame_count = selected_items
        .iter()
        .filter(|i| i.kind != SpatialItemKind::Frame)
        .count();
    let same_group_level = selected_items
        .iter()
        .all(|item| item.parent_group_id == selected_items[0].parent_group_id);
    let has_unlocked_non_frame = selected_items
        .iter()
        .any(|i| !i.locked && i.kind != SpatialItemKind::Frame);
    let has_mindmap_node = selected_items.iter().any(|item| item.in_mindmap);
    let has_non_connector = selected_items
        .iter()
        .any(|item| item.kind != SpatialItemKind::Connector);
    let can_frame_section = same_group_level && has_unlocked_non_frame;
    let can_group_section =
        non_frame_count == selected_count && same_group_level && !has_mindmap_node;
    let can_wrap_frame = selected_count >= 2
        && same_group_level
        && has_unlocked_non_frame
        && !has_mindmap_node
        && has_non_connector;
    let alignable_count = selected_items
        .iter()
        .filter(|item| {
            !matches!(
                item.kind,
                SpatialItemKind::Connector | SpatialItemKind::Group
            )
        })
        .count();
    let can_align = alignable_count >= 2 && !has_mindmap_node;
    let can_group = selected_count >= 2 && can_group_section && has_non_connector;
    let can_distribute = can_align && alignable_count >= 3;
    let single = (selected_count == 1).then_some(selected_items[0]);
    let can_release_from_group = single.is_some_and(|i| i.parent_group_id.is_some());
    let can_draw_connector = single.is_some_and(|i| {
        !matches!(
            i.kind,
            SpatialItemKind::Connector
                | SpatialItemKind::Brush
                | SpatialItemKind::Highlighter
                | SpatialItemKind::Group
        )
    });
    let has_frame_actions = single.is_some_and(|i| i.kind == SpatialItemKind::Frame);
    let can_ungroup_frames = !mixed_kinds
        && selection_kind == SpatialItemKind::Frame
        && selected_count >= 2
        && selected_items.iter().any(|i| !i.locked);
    let has_group_actions = single.is_some_and(|i| i.kind == SpatialItemKind::Group);
    let mindmap = single
        .filter(|i| i.in_mindmap)
        .and_then(|i| find_mindmap_for_node(snapshot, &i.id));
    let mut typographies: Vec<ElementTypography> = Vec::new();
    let mut can_copy_markdown = false;
    let mut surface_block: Option<SurfaceBlockToolbarSummary> = None;

    let mut has_fill = false;
    let mut has_stroke = false;
    let mut has_text_color = false;
    let mut has_text_align = false;
    let mut has_stroke_style = false;
    let mut has_stroke_width = false;
    let mut has_rough_style = false;
    let mut has_font_size = false;
    let mut has_shape_type = false;
    let mut has_connector_props = false;
    let mut shape_has_text = false;
    let mut connector_has_label = false;
    let mut can_add_text = false;
    let mut has_note_display = false;
    let mut has_note_shadow = false;
    let mut note_is_page_root = false;
    let mut has_highlighter_width = false;
    let mut has_standard_width = false;
    let mut has_note_fill = false;
    let mut has_non_note_fill = false;
    let mut is_shape_text = false;

    let mut fill_color = None;
    let mut stroke_color = None;
    let mut text_color = None;
    let mut fill_color_value = None;
    let mut stroke_color_value = None;
    let mut text_color_value = None;
    let mut text_align = TextAlign::Center;
    let mut stroke_style = StrokeStyle::Solid;
    let mut stroke_width = 2.0;
    let mut scribbled = false;
    let mut font_size = 16.0;
    let mut shape_preset = ShapePreset::Rect;
    let mut connector_mode = ConnectorMode::Curve;
    let mut front_endpoint = EndpointStyle::None;
    let mut rear_endpoint = EndpointStyle::Arrow;
    let mut note_in_page = false;
    let mut note_shadow: Option<String> = None;
    let mut note_border_style_val = StrokeStyle::None;
    let mut note_border_size_val = 4.0_f64;
    let mut note_border_radius_val = 8.0_f64;
    let mut note_auto_height = true;
    let mut note_scale_val = 1.0_f32;
    let mut primary_page_note_cache: Option<Option<&str>> = None;

    let mut got_fill = false;
    let mut got_stroke = false;
    let mut got_text_color = false;
    let mut got_text_align = false;
    let mut got_style = false;
    let mut got_rough = false;
    let mut got_font = false;
    let mut got_shape = false;
    let mut got_connector = false;
    let mut got_note_mode = false;
    let mut got_note_shadow = false;

    let multi_targets =
        (selected_count > 1).then(|| resolve_multi_targets(snapshot, selected_items));

    for (idx, item) in selected_items.iter().enumerate() {
        is_locked |= item.locked;
        if mixed_kinds {
            if let Some((blocks, elements)) = &multi_targets {
                is_locked |= blocks[idx]
                    .is_some_and(|node| prop_bool(node, "prop:lockedBySelf", false))
                    || elements[idx].is_some_and(|el| el.locked_by_self);
            }
            continue;
        }
        match item.kind {
            SpatialItemKind::Shape => {
                if !has_mindmap_node {
                    has_fill = true;
                    has_non_note_fill = true;
                    has_stroke = true;
                    has_stroke_style = true;
                    has_stroke_width = true;
                    has_standard_width = true;
                    has_rough_style = true;
                    has_shape_type = true;
                }
                is_shape_text = true;
            }
            SpatialItemKind::Connector => {
                has_stroke = true;
                has_stroke_style = true;
                has_stroke_width = true;
                has_standard_width = true;
                has_rough_style = true;
                has_connector_props = true;
            }
            SpatialItemKind::Brush => {
                has_stroke = true;
                has_stroke_width = true;
                has_standard_width = true;
            }
            SpatialItemKind::Highlighter => {
                has_stroke = true;
                has_stroke_width = true;
                has_highlighter_width = true;
            }
            SpatialItemKind::SurfaceText => {
                has_stroke = true;
                has_font_size = true;
                has_text_align = true;
            }
            SpatialItemKind::EdgelessText => {
                has_stroke = true;
                has_text_align = true;
            }
            SpatialItemKind::Note => {
                has_fill = true;
                has_note_fill = true;
                has_note_shadow = true;
                let primary_page_note_id = *primary_page_note_cache.get_or_insert_with(|| {
                    snapshot
                        .root
                        .as_ref()?
                        .children
                        .iter()
                        .find(|note| note.is_page_visible_note())
                        .map(|note| note.id.as_str())
                });
                if primary_page_note_id == Some(item.id.as_str()) {
                    note_is_page_root = true;
                } else {
                    has_note_display = true;
                }
            }
            SpatialItemKind::Frame => {
                has_fill = true;
                has_non_note_fill = true;
            }
            SpatialItemKind::Group
            | SpatialItemKind::SurfaceBlock
            | SpatialItemKind::SurfaceCard => {}
        }

        let Some(root) = snapshot.root.as_ref() else {
            continue;
        };
        if item.kind.is_block() {
            let block_node = match &multi_targets {
                Some((blocks, _)) => blocks[idx],
                None => snapshot.block(&item.id),
            };
            if let Some(node) = block_node {
                if super::prop_bool(node, "prop:lockedBySelf", false) {
                    is_locked = true;
                }
                if matches!(item.kind, SpatialItemKind::Note | SpatialItemKind::Frame) && !got_fill
                {
                    // A frame without a stored background is transparent (`FrameBlockModel`).
                    let frame_default = (item.kind == SpatialItemKind::Frame)
                        .then(|| JsonValue::String("transparent".into()));
                    if let Some(bg) = node.props.get("prop:background").or(frame_default.as_ref()) {
                        if let Some(c) = resolve_edgeless_color(bg, theme) {
                            fill_color = Some(c);
                        }
                        if let Some(cv) = json_to_color_value(bg) {
                            fill_color_value = Some(cv);
                        }
                        got_fill = true;
                    }
                }
                if matches!(
                    item.kind,
                    SpatialItemKind::Note | SpatialItemKind::EdgelessText
                ) {
                    can_copy_markdown |= !node.children.is_empty();
                }
                if item.kind == SpatialItemKind::Note {
                    if !got_note_mode && let BlockContent::Note { display_mode, .. } = &node.content
                    {
                        note_in_page = *display_mode != NoteDisplayMode::EdgelessOnly;
                        got_note_mode = true;
                    }
                    if !got_note_shadow {
                        note_shadow = Some(note_shadow_type(node).to_string());
                        if let Some((bs, bw)) = note_border_style(node) {
                            note_border_style_val = match bs {
                                ui::BorderStyle::Solid => StrokeStyle::Solid,
                                ui::BorderStyle::Dashed => StrokeStyle::Dash,
                            };
                            note_border_size_val = bw as f64;
                        } else {
                            note_border_style_val = StrokeStyle::None;
                        }
                        note_border_radius_val = note_border_radius(node) as f64;
                        note_auto_height = !note_collapse(node);
                        note_scale_val = note_scale(node);
                        got_note_shadow = true;
                    }
                }
                if item.kind == SpatialItemKind::SurfaceBlock && single.is_some() {
                    surface_block =
                        super::media_toolbar::summarize_surface_block(node, &can_download_blob);
                }
                if item.kind == SpatialItemKind::EdgelessText {
                    let prop = |key| {
                        node.props
                            .get(key)
                            .and_then(|value| value.as_str())
                            .unwrap_or("")
                    };
                    let weight_owned = node.props.get("prop:fontWeight").and_then(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .or_else(|| v.as_i64().map(|n| n.to_string()))
                    });
                    typographies.push(ElementTypography::new(
                        prop("prop:fontFamily"),
                        weight_owned.as_deref().unwrap_or(""),
                        prop("prop:fontStyle"),
                    ));
                    if !got_stroke && let Some(col) = node.props.get("prop:color") {
                        if let Some(c) = resolve_edgeless_color(col, theme) {
                            stroke_color = Some(c);
                        }
                        if let Some(cv) = json_to_color_value(col) {
                            stroke_color_value = Some(cv);
                        }
                        got_stroke = true;
                    }
                    if !got_text_align
                        && let Some(a) = node
                            .props
                            .get("prop:textAlign")
                            .and_then(|v| v.as_str())
                            .and_then(TextAlign::parse)
                    {
                        text_align = a;
                        got_text_align = true;
                    }
                }
            }
            continue;
        }
        let surface_el = match &multi_targets {
            Some((_, els)) => els[idx],
            None => root.walk().find_map(|node| {
                let BlockContent::Surface { elements, .. } = &node.content else {
                    return None;
                };
                elements.iter().find(|e| e.id == item.id)
            }),
        };
        if let Some(el) = surface_el {
            if el.locked_by_self {
                is_locked = true;
            }
            match &el.kind {
                SurfaceElementKind::Shape(s) => {
                    let has_txt = !s.text.plain.is_empty();
                    can_copy_markdown |= has_txt;
                    if !has_mindmap_node {
                        if has_txt {
                            typographies.push(ElementTypography::new(
                                &s.font_family,
                                &s.font_weight,
                                &s.font_style,
                            ));
                            shape_has_text = true;
                            has_text_color = true;
                            has_text_align = true;
                            has_font_size = true;
                        } else if single.is_some() {
                            can_add_text = true;
                        }
                    }
                    take_first_color_val(
                        &mut got_fill,
                        &mut fill_color,
                        &mut fill_color_value,
                        theme,
                        &s.fill_color,
                        (!s.filled).then(|| ColorValue::Single("transparent".into())),
                        false,
                    );
                    take_first_color_val(
                        &mut got_stroke,
                        &mut stroke_color,
                        &mut stroke_color_value,
                        theme,
                        &s.stroke_color,
                        None,
                        false,
                    );
                    take_first_color_val(
                        &mut got_text_color,
                        &mut text_color,
                        &mut text_color_value,
                        theme,
                        &s.color,
                        None,
                        false,
                    );
                    if !got_text_align {
                        text_align = s.text_align;
                        got_text_align = true;
                    }
                    if !got_style {
                        stroke_style = s.stroke_style;
                        stroke_width = s.stroke_width;
                        got_style = true;
                    }
                    if !got_rough {
                        scribbled = s.shape_style == ShapeStyle::Scribbled;
                        got_rough = true;
                    }
                    if !got_font {
                        font_size = s.font_size;
                        got_font = true;
                    }
                    if !got_shape {
                        shape_preset = shape_preset_from_read(s.shape_type, s.radius);
                        got_shape = true;
                    }
                }
                SurfaceElementKind::Connector(c) => {
                    let has_lbl = !c.text.plain.is_empty();
                    if has_lbl {
                        typographies.push(ElementTypography::new(
                            &c.label_style.font_family,
                            &c.label_style.font_weight,
                            &c.label_style.font_style,
                        ));
                        connector_has_label = true;
                        has_text_color = true;
                        take_first_color_val(
                            &mut got_text_color,
                            &mut text_color,
                            &mut text_color_value,
                            theme,
                            &c.label_style.color,
                            None,
                            false,
                        );
                        has_font_size = true;
                        has_text_align = true;
                    } else if single.is_some() {
                        can_add_text = true;
                    }
                    take_first_color_val(
                        &mut got_stroke,
                        &mut stroke_color,
                        &mut stroke_color_value,
                        theme,
                        &c.stroke,
                        None,
                        false,
                    );
                    if !got_style {
                        stroke_style = c.stroke_style;
                        stroke_width = c.stroke_width;
                        got_style = true;
                    }
                    if !got_rough {
                        scribbled = c.rough;
                        got_rough = true;
                    }
                    if !got_font {
                        font_size = c.label_style.font_size;
                        got_font = true;
                    }
                    if !got_text_align && has_lbl {
                        text_align = c.label_style.text_align;
                        got_text_align = true;
                    }
                    if !got_connector {
                        connector_mode = c.mode;
                        front_endpoint = c.front_endpoint_style;
                        rear_endpoint = c.rear_endpoint_style;
                        got_connector = true;
                    }
                }
                SurfaceElementKind::Brush(s) | SurfaceElementKind::Highlighter(s) => {
                    let is_highlighter = matches!(el.kind, SurfaceElementKind::Highlighter(_));
                    take_first_color_val(
                        &mut got_stroke,
                        &mut stroke_color,
                        &mut stroke_color_value,
                        theme,
                        &s.color,
                        None,
                        is_highlighter,
                    );
                    if !got_style {
                        stroke_width = s.line_width;
                        got_style = true;
                    }
                }
                SurfaceElementKind::Text(t) => {
                    can_copy_markdown |= !t.text.is_empty();
                    typographies.push(ElementTypography::new(
                        &t.font_family,
                        &t.font_weight,
                        &t.font_style,
                    ));
                    take_first_color_val(
                        &mut got_stroke,
                        &mut stroke_color,
                        &mut stroke_color_value,
                        theme,
                        &t.color,
                        None,
                        false,
                    );
                    if !got_font {
                        font_size = t.font_size;
                        got_font = true;
                    }
                    if !got_text_align {
                        text_align = t.text_align;
                        got_text_align = true;
                    }
                }
                _ => {}
            }
        }
    }

    let typography = ElementTypography::most_common(&typographies);
    Some(ElementToolbarSummary {
        is_locked,
        can_release_from_group,
        can_wrap_frame,
        can_group,
        can_frame_section,
        can_group_section: can_group_section && mindmap.is_none(),
        can_copy_markdown,
        can_align,
        can_distribute,
        can_draw_connector,
        has_fill,
        has_stroke,
        stroke_is_text: !mixed_kinds && selection_kind == SpatialItemKind::EdgelessText,
        has_text_color,
        has_text_align,
        has_stroke_style,
        has_stroke_width: has_stroke_width && !(has_highlighter_width && has_standard_width),
        has_rough_style,
        has_font_size,
        has_shape_type,
        has_connector_props,
        shape_has_text,
        connector_has_label,
        can_add_text,
        has_note_display,
        has_note_shadow,
        note_is_page_root,
        has_frame_actions,
        can_ungroup_frames,
        has_group_actions,
        is_highlighter_width: has_highlighter_width && !has_standard_width,
        is_note_fill: has_note_fill && !has_non_note_fill,
        is_shape_text,
        mindmap,
        surface_block,
        fill_color: fill_color.unwrap_or_else(|| {
            theme
                .css_color("--affine-palette-shape-yellow")
                .unwrap_or(palette.brand)
        }),
        stroke_color: stroke_color.unwrap_or_else(|| {
            theme
                .css_color("--affine-v2-edgeless-palette-black")
                .unwrap_or(palette.text_primary)
        }),
        text_color: text_color.unwrap_or(palette.text_primary),
        fill_color_value: fill_color_value.unwrap_or_else(|| ColorValue::Single("#fcd34d".into())),
        stroke_color_value: stroke_color_value.unwrap_or_else(|| ColorValue::Themed {
            light: "#000000".into(),
            dark: "#ffffff".into(),
        }),
        text_color_value: text_color_value.unwrap_or_else(|| ColorValue::Single("#000000".into())),
        text_align,
        stroke_style,
        stroke_width,
        scribbled,
        font_size,
        typography,
        shape_preset,
        connector_mode,
        front_endpoint,
        rear_endpoint,
        note_in_page,
        note_shadow: note_shadow.unwrap_or_else(|| "--affine-note-shadow-box".to_string()),
        note_border_style: note_border_style_val,
        note_border_size: note_border_size_val,
        note_border_radius: note_border_radius_val,
        note_auto_height,
        note_scale: note_scale_val,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edgeless::{SpatialItemInfo, SpatialItemKind, WorldRect};
    use blocksuite_playground_doc::read::{
        BlockNode, RichText, SurfaceElement, SurfaceShape, VerticalAlign,
    };
    use std::collections::{BTreeMap, BTreeSet};

    fn dummy_item(id: &str, kind: SpatialItemKind, in_mindmap: bool) -> SpatialItemInfo {
        SpatialItemInfo {
            id: id.into(),
            kind,
            shape_type: None,
            surface_id: Some("surf".into()),
            rect: WorldRect::new(0.0, 0.0, 100.0, 50.0),
            rotate_deg: 0.0,
            index: "a0".into(),
            scale: 1.0,
            stroke_width: 2.0,
            polyline: Vec::new(),
            frame_children: Vec::new(),
            group_children: Vec::new(),
            parent_group_id: None,
            title_pill_rect: None,
            locked: false,
            in_mindmap,
            is_mindmap_container: false,
        }
    }

    #[test]
    fn mixed_selection_resolves_targets_and_exposes_shared_actions() {
        let shape = SurfaceElement {
            id: "s1".into(),
            index: "a0".into(),
            hidden: false,
            locked_by_self: false,
            seed: 1,
            rotate: 0.0,
            props: BTreeMap::new(),
            kind: SurfaceElementKind::Shape(SurfaceShape {
                shape_type: ShapeType::Rect,
                radius: 0.2,
                xywh: [0.0, 0.0, 80.0, 40.0],
                filled: true,
                fill_color: ColorValue::Single("#ff0000".into()),
                stroke_color: ColorValue::Single("#000000".into()),
                stroke_width: 3.0,
                stroke_style: StrokeStyle::Dash,
                shape_style: ShapeStyle::General,
                roughness: 1.0,
                text: RichText::default(),
                text_display: true,
                color: ColorValue::Single("#111111".into()),
                font_family: "sans".into(),
                font_size: 18.0,
                font_weight: "400".into(),
                font_style: "normal".into(),
                text_align: TextAlign::Left,
                text_vertical_align: VerticalAlign::Center,
                padding: [0.0, 0.0],
            }),
        };
        let note = BlockNode {
            id: "n1".into(),
            flavour: "affine:note".into(),
            version: Some(1),
            content: BlockContent::Note {
                xywh: "[0,0,200,100]".into(),
                display_mode: NoteDisplayMode::Both,
                background: serde_json::Value::Null,
                hidden: false,
            },
            props: BTreeMap::from([("prop:background".into(), serde_json::json!("#00ff00"))]),
            children: Vec::new(),
        };
        let surface = BlockNode {
            id: "surf".into(),
            flavour: "affine:surface".into(),
            version: Some(1),
            content: BlockContent::Surface {
                element_count: 1,
                elements: vec![shape],
            },
            props: BTreeMap::new(),
            children: Vec::new(),
        };
        let root = BlockNode {
            id: "page".into(),
            flavour: "affine:page".into(),
            version: Some(1),
            content: BlockContent::Page {
                title: RichText::default(),
            },
            props: BTreeMap::new(),
            children: vec![note, surface],
        };
        let snapshot = PageSnapshot {
            doc_id: "d".into(),
            surface_ref_registration: Default::default(),
            root: Some(root),
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let mut authoring = EdgelessAuthoringState::default();
        authoring.selection = BTreeSet::from(["s1".into(), "n1".into()]);
        authoring.painted_items = vec![
            dummy_item("s1", SpatialItemKind::Shape, false),
            dummy_item("n1", SpatialItemKind::Note, false),
        ]
        .into();
        let theme = PlaygroundTheme::Light;
        let palette = Palette::new(theme);
        let summary = summarize_element_toolbar(&snapshot, &authoring, theme, &palette, |_| false)
            .expect("summary");
        assert!(summary.can_align && summary.can_group);
        assert!(!summary.has_fill && !summary.has_stroke && !summary.has_note_shadow);
        let items: Vec<_> = authoring.painted_items.iter().collect();
        let (blocks, surface_elements) = resolve_multi_targets(&snapshot, &items);
        assert_eq!(blocks[1].map(|note| note.id.as_str()), Some("n1"));
        assert_eq!(
            surface_elements[0].map(|shape| shape.id.as_str()),
            Some("s1")
        );

        authoring.selection.retain(|id| id == "s1");
        let shape = summarize_element_toolbar(&snapshot, &authoring, theme, &palette, |_| false)
            .expect("shape summary");
        assert_eq!(shape.fill_color_value, ColorValue::Single("#ff0000".into()));
        assert_eq!(shape.stroke_width, 3.0);
        assert_eq!(shape.shape_preset, ShapePreset::RoundedRect);

        // Mindmap container (`is_mindmap_container: true`, `in_mindmap: false`) selected with
        // two normal shapes must still allow group, frame, and align actions.
        let mut mm_container = dummy_item("mm-root-container", SpatialItemKind::Group, false);
        mm_container.is_mindmap_container = true;
        authoring.selection =
            BTreeSet::from(["mm-root-container".into(), "s1".into(), "s2".into()]);
        authoring.painted_items = vec![
            mm_container,
            dummy_item("s1", SpatialItemKind::Shape, false),
            dummy_item("s2", SpatialItemKind::Shape, false),
        ]
        .into();
        let mm_mix = summarize_element_toolbar(&snapshot, &authoring, theme, &palette, |_| false)
            .expect("mindmap container + shapes summary");
        assert!(mm_mix.can_group && mm_mix.can_wrap_frame && mm_mix.can_align);
    }
}
