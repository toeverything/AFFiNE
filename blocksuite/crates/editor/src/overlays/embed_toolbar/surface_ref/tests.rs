use std::collections::BTreeMap;

use blocksuite_playground_doc::read::{
    BlockContent, BlockNode, MindmapLayoutType, MindmapStyle, RichText, SurfaceElement,
    SurfaceElementKind, SurfaceMindmap,
};

use super::*;

#[test]
fn surface_ref_toolbar_title_icon_follows_the_live_target() {
    let element = |id: &str, kind| SurfaceElement {
        id: id.to_string(),
        index: "a0".into(),
        hidden: false,
        locked_by_self: false,
        seed: 1,
        rotate: 0.0,
        props: BTreeMap::new(),
        kind,
    };
    let node = |id: &str, flavour: &str, content, children| BlockNode {
        id: id.into(),
        flavour: flavour.into(),
        version: Some(1),
        content,
        props: BTreeMap::new(),
        children,
    };
    let elements = vec![
        element(
            "group",
            SurfaceElementKind::Group {
                title: RichText::default(),
                children: Vec::new(),
            },
        ),
        element(
            "mindmap",
            SurfaceElementKind::Mindmap(SurfaceMindmap {
                layout_type: MindmapLayoutType::Right,
                style: MindmapStyle::One,
                nodes: BTreeMap::new(),
            }),
        ),
        element(
            "other",
            SurfaceElementKind::Unknown {
                element_type: "other".into(),
            },
        ),
    ];
    let frame = node(
        "frame",
        "affine:frame",
        BlockContent::Frame {
            title: RichText::default(),
            xywh: "[0,0,100,100]".into(),
        },
        vec![],
    );
    let surface = node(
        "surface",
        "affine:surface",
        BlockContent::Surface {
            element_count: elements.len(),
            elements,
        },
        vec![frame],
    );
    let snapshot = PageSnapshot {
        doc_id: "page".into(),
        root: Some(surface),
        detached: vec![],
        surface_ref_registration: Default::default(),
        lookup: Default::default(),
    };

    for (id, icon) in [
        ("frame", Some("FrameIcon")),
        ("group", Some("GroupIcon")),
        ("mindmap", Some("MindmapIcon")),
        ("other", Some("EdgelessIcon")),
        ("missing", None),
    ] {
        assert_eq!(
            surface_ref_title(&snapshot, id, Locale::En).map(|(actual, _)| actual),
            icon
        );
    }
}
