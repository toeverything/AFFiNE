//! Page body block accessibility node construction (Paragraph, Image, Attachment, SurfaceRef).

use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
};
use affine_i18n::Key;
use ui_i18n::Locale;

use super::page::BLOCK_PREFIX;
use crate::state::MobileDocBlock;

fn surface_ref_label(ref_flavour: &str, title: &str, caption: &str, locale: Locale) -> String {
    let caption = caption.trim();
    if !caption.is_empty() {
        return caption.to_owned();
    }
    let title = title.trim();
    if !title.is_empty() {
        return title.to_owned();
    }
    playground::PlaygroundView::surface_ref_fallback_label(ref_flavour, locale).to_owned()
}

/// Insert the node of `block` and return its ID.
pub(super) fn insert_block_node(
    block: &MobileDocBlock,
    locale: Locale,
    bounds: AccessibilityBounds,
    focused: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
) -> String {
    let id = format!("{BLOCK_PREFIX}{}", block.id());
    let (role, name, value) = match block {
        MobileDocBlock::Paragraph { text, .. } => (AccessibilityRole::Document, text.clone(), None),
        MobileDocBlock::Image {
            caption,
            width,
            height,
            mime_type,
            ..
        } => (
            AccessibilityRole::Image,
            if caption.trim().is_empty() {
                format!(
                    "{} {width}×{height}",
                    Key::MobileShellMediaImageLabel.t(locale)
                )
            } else {
                caption.clone()
            },
            Some(mime_type.clone()),
        ),
        MobileDocBlock::Attachment {
            name, mime_type, ..
        } => (
            AccessibilityRole::Region,
            name.clone(),
            Some(mime_type.clone()),
        ),
        MobileDocBlock::SurfaceRef {
            ref_flavour,
            title,
            caption,
            ..
        } => (
            AccessibilityRole::Region,
            surface_ref_label(ref_flavour, title, caption, locale),
            Some(ref_flavour.clone()),
        ),
    };
    nodes.insert(
        id.clone(),
        AccessibilityNode {
            id: id.clone(),
            role,
            name,
            value,
            state: AccessibilityState::default(),
            focused,
            bounds,
            children: Vec::new(),
        },
    );
    id
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use affine_client::{AccessibilityBounds, AccessibilityRole};
    use playground::PlaygroundView;
    use ui_i18n::Locale;

    use super::insert_block_node;
    use crate::state::MobileDocBlock;

    #[test]
    fn surface_ref_block_node_exports_stable_id_role_and_label_priority() {
        let cases = [
            (
                "caption beats title",
                "sr-caption",
                "affine:frame",
                "Board Frame",
                "  Custom caption  ",
                Locale::En,
                "Custom caption".to_owned(),
            ),
            (
                "title beats flavour fallback",
                "sr-title",
                "affine:frame",
                "  Architecture Map  ",
                "   ",
                Locale::En,
                "Architecture Map".to_owned(),
            ),
            (
                "frame fallback en",
                "sr-frame",
                "affine:frame",
                "",
                "",
                Locale::En,
                PlaygroundView::surface_ref_fallback_label("affine:frame", Locale::En).to_owned(),
            ),
            (
                "mindmap fallback zh",
                "sr-mindmap",
                "mindmap",
                "",
                "",
                Locale::ZhHans,
                PlaygroundView::surface_ref_fallback_label("mindmap", Locale::ZhHans).to_owned(),
            ),
            (
                "group fallback en",
                "sr-group",
                "group",
                "",
                "",
                Locale::En,
                PlaygroundView::surface_ref_fallback_label("group", Locale::En).to_owned(),
            ),
            (
                "unknown flavour fallback",
                "sr-other",
                "custom:shape",
                "",
                "",
                Locale::En,
                PlaygroundView::surface_ref_fallback_label("custom:shape", Locale::En).to_owned(),
            ),
        ];

        for (label, id, flavour, title, caption, locale, expected_name) in cases {
            let block = MobileDocBlock::SurfaceRef {
                id: id.to_owned(),
                reference: format!("ref-{id}"),
                ref_flavour: flavour.to_owned(),
                title: title.to_owned(),
                caption: caption.to_owned(),
            };
            let bounds = AccessibilityBounds {
                x: 24.0,
                y: 220.0,
                width: 342.0,
                height: 180.0,
            };
            let mut nodes = BTreeMap::new();
            let node_id = insert_block_node(&block, locale, bounds, false, &mut nodes);
            assert_eq!(node_id, format!("mobile.page.block.{id}"), "{label}");
            let node = nodes.get(&node_id).expect("inserted node");
            assert_eq!(node.role, AccessibilityRole::Region, "{label}");
            assert_eq!(node.name, expected_name, "{label}");
            assert_eq!(node.value.as_deref(), Some(flavour), "{label}");
            assert_eq!(node.bounds, bounds, "{label}");
        }
    }

    #[test]
    fn mindmap_surface_ref_exports_root_node_title_in_mobile_a11y_tree() {
        use blocksuite_playground_doc::read::{
            BlockContent, BlockNode, ColorValue, MindmapLayoutType, MindmapNodeDetail,
            MindmapStyle, PageSnapshot, RichText, ShapeStyle, ShapeType, StrokeStyle,
            SurfaceElement, SurfaceElementKind, SurfaceMindmap, SurfaceShape, TextAlign,
            VerticalAlign,
        };

        let root_shape = SurfaceElement {
            id: "mm-root-shape".into(),
            index: "a0".into(),
            hidden: false,
            locked_by_self: false,
            seed: 1,
            rotate: 0.0,
            props: BTreeMap::new(),
            kind: SurfaceElementKind::Shape(SurfaceShape {
                shape_type: ShapeType::Rect,
                radius: 0.0,
                xywh: [0.0, 0.0, 160.0, 48.0],
                filled: true,
                fill_color: ColorValue::Single(String::new()),
                stroke_color: ColorValue::Single(String::new()),
                stroke_width: 1.0,
                stroke_style: StrokeStyle::Solid,
                shape_style: ShapeStyle::General,
                roughness: 1.0,
                text: RichText {
                    plain: "  Mindmap Root Topic  ".into(),
                    delta: Vec::new(),
                },
                text_display: true,
                color: ColorValue::Single(String::new()),
                font_family: String::new(),
                font_size: 14.0,
                font_weight: String::new(),
                font_style: String::new(),
                text_align: TextAlign::Center,
                text_vertical_align: VerticalAlign::Center,
                padding: [0.0, 0.0],
            }),
        };
        let mindmap = SurfaceElement {
            id: "mm-1".into(),
            index: "a1".into(),
            hidden: false,
            locked_by_self: false,
            seed: 2,
            rotate: 0.0,
            props: BTreeMap::new(),
            kind: SurfaceElementKind::Mindmap(SurfaceMindmap {
                layout_type: MindmapLayoutType::Right,
                style: MindmapStyle::One,
                nodes: BTreeMap::from([(
                    "mm-root-shape".into(),
                    MindmapNodeDetail {
                        parent: None,
                        index: "a0".into(),
                        collapsed: false,
                    },
                )]),
            }),
        };
        let sref_node = BlockNode {
            id: "sr-mm".into(),
            flavour: "affine:surface-ref".into(),
            version: Some(1),
            content: BlockContent::SurfaceRef {
                reference: "mm-1".into(),
                ref_flavour: "mindmap".into(),
                caption: String::new(),
            },
            props: BTreeMap::new(),
            children: Vec::new(),
        };
        let surface_node = BlockNode {
            id: "surf-1".into(),
            flavour: "affine:surface".into(),
            version: Some(5),
            content: BlockContent::Surface {
                element_count: 2,
                elements: vec![root_shape, mindmap],
            },
            props: BTreeMap::new(),
            children: vec![sref_node],
        };
        let root = BlockNode {
            id: "page-1".into(),
            flavour: "affine:page".into(),
            version: Some(2),
            content: BlockContent::Page {
                title: RichText {
                    plain: "Doc".into(),
                    delta: Vec::new(),
                },
            },
            props: BTreeMap::new(),
            children: vec![surface_node],
        };
        let snapshot = PageSnapshot {
            doc_id: "doc-mm".into(),
            root: Some(root),
            detached: Vec::new(),
            surface_ref_registration: Default::default(),
            lookup: Default::default(),
        };

        let blocks = crate::workspace_bridge::blocks_from_snapshot(&snapshot, &|_| None);
        let sref = blocks
            .iter()
            .find(|b| b.id() == "sr-mm")
            .expect("SurfaceRef block extracted from snapshot");
        let mut nodes = BTreeMap::new();
        let node_id = insert_block_node(
            sref,
            Locale::En,
            AccessibilityBounds {
                x: 24.0,
                y: 120.0,
                width: 342.0,
                height: 180.0,
            },
            false,
            &mut nodes,
        );
        let node = nodes.get(&node_id).expect("a11y node");
        assert_eq!(node.id, "mobile.page.block.sr-mm");
        assert_eq!(node.role, AccessibilityRole::Region);
        assert_eq!(node.value.as_deref(), Some("mindmap"));
        assert_eq!(
            node.name, "Mindmap Root Topic",
            "mindmap SurfaceRef must export root shape text via single-source resolver"
        );
    }
}
