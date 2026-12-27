use blocksuite_playground_doc::read::{
    BlockContent, BlockNode, PageSnapshot, RichText, SurfaceElement,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn text(label: &str) -> RichText {
    RichText {
        plain: label.into(),
        delta: vec![y_octo::TextDeltaOp::Insert {
            insert: y_octo::TextInsert::Text(label.into()),
            format: None,
        }],
    }
}

pub fn seed_board(label: &str) -> PageSnapshot {
    let mut seed = 314159265_u32;
    let mut elements = Vec::new();
    let mut push = |id: String, mut props: Value, label: &str| {
        props["index"] = json!(format!("a{:04}", elements.len()));
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        props["seed"] = json!((seed >> 1) as i32);
        elements.push(SurfaceElement::from_properties(id, props, text(label)));
    };
    for i in 0..140 {
        let x = 40 + (i % 14) * 164;
        let y = 48 + (i / 14) * 102;
        push(
            format!("shape-{i}"),
            json!({
                "type":"shape","xywh":[x,y,126,68],"shapeStyle":"Scribbled",
                "strokeWidth":3,"strokeColor":"#305988","filled":true,
                "fillColor":"#88bbdd","roughness":1
            }),
            if i == 0 {
                label
            } else if i % 2 == 0 {
                "Attached label"
            } else {
                ""
            },
        );
    }
    for i in 0..58 {
        let x = 48 + (i % 14) * 164;
        let y = 120 + (i / 14) * 102;
        push(
            format!("text-{i}"),
            json!({"type":"text","xywh":[x,y,142,24],"fontSize":16}),
            "Independent label",
        );
    }
    for i in 0..52 {
        let (source, target, mode) = if i < 31 {
            let first = i + i / 13;
            (
                json!({"id": format!("shape-{first}"), "position":[1,0.5]}),
                json!({"id": format!("shape-{}", first + 1), "position":[0,0.5]}),
                1,
            )
        } else {
            let x = 50 + (i - 31) * 88;
            (
                json!({"position":[x, 400]}),
                json!({"position":[x + 82, 456]}),
                i % 3,
            )
        };
        push(
            format!("connector-{i}"),
            json!({"type":"connector","mode":mode,"source":source,"target":target,
                   "strokeWidth":2,"stroke":"#506077"}),
            "Link",
        );
    }
    let surface = BlockNode {
        id: "synthetic-surface".into(),
        flavour: "affine:surface".into(),
        version: None,
        props: BTreeMap::new(),
        content: BlockContent::Surface {
            element_count: elements.len(),
            elements,
        },
        children: vec![],
    };
    PageSnapshot {
        doc_id: "synthetic_board_250".into(),
        surface_ref_registration: Default::default(),
        root: Some(BlockNode {
            id: "synthetic-page".into(),
            flavour: "affine:page".into(),
            version: None,
            props: BTreeMap::new(),
            content: BlockContent::Page {
                title: RichText::default(),
            },
            children: vec![surface],
        }),
        detached: vec![],
        lookup: Default::default(),
    }
}
