use std::collections::BTreeMap;

use blocksuite_playground_doc::{
    read::BlockNode,
    schema::{BlockSpec, ListType, ParagraphType},
};
use y_octo::SessionValue;

use super::*;
use crate::layout_splice::PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS;

fn cross_block_doc() -> DocState {
    let mut doc = DocState::new("cross-block-preedit", 73).expect("doc");
    doc.workspace
        .create_page(HOME_PAGE_ID, "Cross Block", 0)
        .expect("page");
    let page = doc.workspace.page_mut(HOME_PAGE_ID).expect("page");
    let mut add = |id: &str, spec: BlockSpec, parent: Option<&str>| {
        page.add_block(id, spec, parent, None, 0).expect("block");
    };
    add(
        "root",
        BlockSpec::Page {
            title: "Cross Block".into(),
        },
        None,
    );
    add("note", BlockSpec::Note { xywh: None }, Some("root"));
    add("head0", paragraph("first block"), Some("note"));
    add("head1", paragraph("second block"), Some("note"));
    add(
        "code0",
        BlockSpec::Code {
            text: "fn demo() { 1 }".into(),
            language: Some("rust".into()),
            caption: String::new(),
        },
        Some("note"),
    );
    add("mid1", paragraph("middle paragraph"), Some("note"));
    add("div1", BlockSpec::Divider, Some("note"));
    add("end1", paragraph("ending paragraph"), Some("note"));
    add("tail0", paragraph("penultimate"), Some("note"));
    add("tail1", paragraph("very last"), Some("note"));
    page.stop_capturing().expect("stop");
    doc
}

fn image_intermediate_doc() -> DocState {
    let mut doc = DocState::new("cross-block-image", 76).expect("doc");
    doc.workspace
        .create_page(HOME_PAGE_ID, "Image Mid", 0)
        .expect("page");
    let page = doc.workspace.page_mut(HOME_PAGE_ID).expect("page");
    let mut add = |id: &str, spec: BlockSpec, parent: Option<&str>| {
        page.add_block(id, spec, parent, None, 0).expect("block");
    };
    add(
        "root",
        BlockSpec::Page {
            title: "Image Mid".into(),
        },
        None,
    );
    add("note", BlockSpec::Note { xywh: None }, Some("root"));
    add("img_start", paragraph("before image"), Some("note"));
    add(
        "img_mid",
        BlockSpec::Image {
            source_id: "missing-img".into(),
            caption: String::new(),
            width: 120.0,
            height: 80.0,
            xywh: None,
        },
        Some("note"),
    );
    add("img_end", paragraph("after image"), Some("note"));
    page.stop_capturing().expect("stop");
    doc
}

fn heading_cross_block_doc() -> DocState {
    let mut doc = DocState::new("cross-block-heading", 75).expect("doc");
    doc.workspace
        .create_page(HOME_PAGE_ID, "Heading Cross", 0)
        .expect("page");
    let page = doc.workspace.page_mut(HOME_PAGE_ID).expect("page");
    let mut add = |id: &str, spec: BlockSpec, parent: Option<&str>| {
        page.add_block(id, spec, parent, None, 0).expect("block");
    };
    add(
        "root",
        BlockSpec::Page {
            title: "Heading Cross".into(),
        },
        None,
    );
    add("note", BlockSpec::Note { xywh: None }, Some("root"));
    add(
        "h_collapsed",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::H2,
            text: "Collapsed section".into(),
        },
        Some("note"),
    );
    add("under_h", paragraph("hidden under heading"), Some("note"));
    add("under_h2", paragraph("second hidden"), Some("note"));
    add(
        "h_next",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::H2,
            text: "Open section".into(),
        },
        Some("note"),
    );
    add(
        "code0",
        BlockSpec::Code {
            text: "fn demo() { 1 }".into(),
            language: Some("rust".into()),
            caption: String::new(),
        },
        Some("note"),
    );
    add("mid1", paragraph("middle paragraph"), Some("note"));
    add("div1", BlockSpec::Divider, Some("note"));
    add("end1", paragraph("ending paragraph"), Some("note"));
    page.set_block_prop(
        "h_collapsed",
        "prop:collapsed",
        SessionValue::Any(Any::True),
        0,
    )
    .expect("collapse heading");
    page.stop_capturing().expect("stop");
    doc
}

fn ineligible_endpoints_doc() -> DocState {
    let mut doc = DocState::new("cross-block-ineligible-endpoints", 74).expect("doc");
    doc.workspace
        .create_page(HOME_PAGE_ID, "Ineligible Endpoints", 0)
        .expect("page");
    let page = doc.workspace.page_mut(HOME_PAGE_ID).expect("page");
    let mut add = |id: &str, spec: BlockSpec, parent: Option<&str>| {
        page.add_block(id, spec, parent, None, 0).expect("block");
    };
    add(
        "root",
        BlockSpec::Page {
            title: "Ineligible Endpoints".into(),
        },
        None,
    );
    add("note", BlockSpec::Note { xywh: None }, Some("root"));
    add("head0", paragraph("first block"), Some("note"));
    add(
        "h_open",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::H2,
            text: "Heading".into(),
        },
        Some("note"),
    );
    add(
        "before_num0",
        paragraph("two before numbered"),
        Some("note"),
    );
    add(
        "before_num",
        paragraph("directly before numbered"),
        Some("note"),
    );
    add(
        "num1",
        BlockSpec::List {
            list_type: ListType::Numbered,
            text: "numbered item".into(),
            checked: false,
            order: Some(1),
        },
        Some("note"),
    );
    add("after_num", paragraph("right after numbered"), Some("note"));
    add("tail0", paragraph("penultimate"), Some("note"));
    add("parent_p", paragraph("parent with child"), Some("note"));
    add("child_p", paragraph("nested child"), Some("parent_p"));
    page.stop_capturing().expect("stop");
    doc
}

fn ineligible_intermediate_doc(mid_spec: BlockSpec) -> DocState {
    let mut doc = DocState::new("cross-block-ineligible-mid", 77).expect("doc");
    doc.workspace
        .create_page(HOME_PAGE_ID, "Ineligible Mid", 0)
        .expect("page");
    let page = doc.workspace.page_mut(HOME_PAGE_ID).expect("page");
    let mut add = |id: &str, spec: BlockSpec, parent: Option<&str>| {
        page.add_block(id, spec, parent, None, 0).expect("block");
    };
    add(
        "root",
        BlockSpec::Page {
            title: "Ineligible Mid".into(),
        },
        None,
    );
    add("note", BlockSpec::Note { xywh: None }, Some("root"));
    add("s0", paragraph("range start"), Some("note"));
    add("mid_bad", mid_spec, Some("note"));
    add("e0", paragraph("range end"), Some("note"));
    page.stop_capturing().expect("stop");
    doc
}

#[test]
fn cross_block_range_preedit_splices_entry_reuses_in_place_and_matches_cold_layout() {
    use Step::*;

    let cases: Vec<(&str, Vec<Step>, ShownPreedit)> = vec![
        (
            "code start with divider intermediate",
            vec![
                Select(("code0", 4), ("end1", 6)),
                Mark("ni", None, None),
                Mark("nihao", None, None),
                Mark("你好", None, None),
            ],
            ShownPreedit::Range {
                block_id: "code0".into(),
                hidden: vec!["mid1".into(), "div1".into(), "end1".into()],
            },
        ),
        (
            "backward cross-block selection",
            vec![
                Select(("end1", 6), ("code0", 4)),
                Mark("ni", None, None),
                Mark("nihao", None, None),
            ],
            ShownPreedit::Range {
                block_id: "code0".into(),
                hidden: vec!["mid1".into(), "div1".into(), "end1".into()],
            },
        ),
        (
            "head range",
            vec![Select(("head0", 2), ("head1", 3)), Mark("你", None, None)],
            ShownPreedit::Range {
                block_id: "head0".into(),
                hidden: vec!["head1".into()],
            },
        ),
        (
            "tail range",
            vec![Select(("tail0", 3), ("tail1", 4)), Mark("好", None, None)],
            ShownPreedit::Range {
                block_id: "tail0".into(),
                hidden: vec!["tail1".into()],
            },
        ),
        (
            "cancel restores range",
            vec![
                Select(("code0", 4), ("end1", 6)),
                Mark("ni", None, None),
                Cancel,
            ],
            ShownPreedit::None,
        ),
        (
            "commit collapses range",
            vec![
                Select(("code0", 4), ("end1", 6)),
                Mark("ni", None, None),
                Commit("你好"),
            ],
            ShownPreedit::None,
        ),
        (
            "range to block transition",
            vec![
                Select(("code0", 4), ("end1", 6)),
                Mark("ni", None, None),
                Caret("tail0", 2),
                Mark("你", None, None),
            ],
            ShownPreedit::Block("tail0".into()),
        ),
        (
            "block to range transition",
            vec![
                Caret("tail0", 2),
                Mark("你", None, None),
                Select(("code0", 4), ("end1", 6)),
                Mark("ni", None, None),
            ],
            ShownPreedit::Range {
                block_id: "code0".into(),
                hidden: vec!["mid1".into(), "div1".into(), "end1".into()],
            },
        ),
    ];

    for (name, steps, expected) in cases {
        let (incremental, cold, shown) = run_both(cross_block_doc, &steps);
        assert_eq!(shown, expected, "{name}: shown_preedit");
        assert_eq!(incremental, cold, "{name}: incremental vs cold");
    }

    // Positive intermediate Image case: hits hide-range splice, 0 snapshot clones, matches cold.
    let view = Headless::open(image_intermediate_doc());
    apply(&view, &Select(("img_start", 3), ("img_end", 3)));
    view.frame();
    let before_hits = PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS.with(Cell::get);
    let before_clones = PAGE_SNAPSHOT_CLONES.with(Cell::get);
    apply(&view, &Mark("ni", None, None));
    view.frame();
    assert_eq!(
        PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS.with(Cell::get) - before_hits,
        1,
        "image intermediate must hit hide-range splice"
    );
    assert_eq!(PAGE_SNAPSHOT_CLONES.with(Cell::get) - before_clones, 0);
    let (inc, cold, shown) = run_both(
        image_intermediate_doc,
        &[
            Select(("img_start", 3), ("img_end", 3)),
            Mark("ni", None, None),
        ],
    );
    assert_eq!(
        shown,
        ShownPreedit::Range {
            block_id: "img_start".into(),
            hidden: vec!["img_mid".into(), "img_end".into()],
        }
    );
    assert_eq!(inc, cold, "image intermediate matches cold layout");
}

#[test]
fn cross_block_preedit_hits_hide_range_splice_then_in_place_with_zero_snapshot_clones() {
    use Step::*;

    let view = Headless::open(cross_block_doc());
    apply(&view, &Select(("code0", 4), ("end1", 6)));
    view.frame();

    let before_clones = PAGE_SNAPSHOT_CLONES.with(Cell::get);
    let before_hits = PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS.with(Cell::get);
    let start_ptr = view.run(|view, _, _| view.flow_layout().expect("layout").blocks.as_ptr());

    // Keystroke 1: None -> Range hits relayout_preedit_hide_range, 0 snapshot clones, 1 laid out.
    apply(&view, &Mark("ni", None, None));
    view.frame();
    let clones_1 = PAGE_SNAPSHOT_CLONES.with(Cell::get) - before_clones;
    let hits_1 = PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS.with(Cell::get) - before_hits;
    let (laid_1, ptr_1, shown_1) = view.run(|view, _, _| {
        let layout = view.flow_layout().expect("layout");
        (
            layout.stats.laid_out,
            layout.blocks.as_ptr(),
            view.shown_preedit.clone(),
        )
    });
    assert_eq!(clones_1, 0, "first keystroke clones");
    assert_eq!(hits_1, 1, "first keystroke hide-range splice hit");
    assert_eq!(laid_1, 1, "first keystroke laid out");
    assert_eq!(ptr_1, start_ptr, "in-place backing buffer on hide-range");
    assert_eq!(
        shown_1,
        ShownPreedit::Range {
            block_id: "code0".into(),
            hidden: vec!["mid1".into(), "div1".into(), "end1".into()],
        }
    );

    // Keystrokes 2..N: Range -> Range hits relayout_in_place, 0 snapshot clones, 1 laid out.
    for text in ["nihao", "你", "你好"] {
        let c0 = PAGE_SNAPSHOT_CLONES.with(Cell::get);
        let h0 = PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS.with(Cell::get);
        apply(&view, &Mark(text, None, None));
        view.frame();
        assert_eq!(PAGE_SNAPSHOT_CLONES.with(Cell::get) - c0, 0, "{text}");
        assert_eq!(
            PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS.with(Cell::get) - h0,
            0,
            "{text}: must stay on relayout_in_place"
        );
        let (laid, ptr) = view.run(|view, _, _| {
            let layout = view.flow_layout().expect("layout");
            (layout.stats.laid_out, layout.blocks.as_ptr())
        });
        assert_eq!(laid, 1, "{text}: laid_out");
        assert_eq!(ptr, start_ptr, "{text}: in-place backing buffer");
    }

    // Cancel: 0 snapshot clones, only code0 re-lays out.
    let c0 = PAGE_SNAPSHOT_CLONES.with(Cell::get);
    apply(&view, &Cancel);
    view.frame();
    assert_eq!(PAGE_SNAPSHOT_CLONES.with(Cell::get) - c0, 0);
    let (laid_cancel, shown_cancel) = view.run(|view, _, _| {
        (
            view.flow_layout().expect("layout").stats.laid_out,
            view.shown_preedit.clone(),
        )
    });
    assert_eq!((laid_cancel, shown_cancel), (1, ShownPreedit::None));
}

#[test]
fn cross_block_preedit_fails_closed_on_ineligible_ranges_and_dirty_preconditions() {
    use Step::*;

    // 1. Directly adjacent ineligible endpoint/neighbor ranges must fall back to ShownPreedit::Page.
    let ineligible_endpoints: Vec<(&str, Vec<Step>)> = vec![
        (
            "heading end",
            vec![Select(("head0", 2), ("h_open", 2)), Mark("ni", None, None)],
        ),
        (
            "numbered list start",
            vec![
                Select(("num1", 2), ("after_num", 2)),
                Mark("ni", None, None),
            ],
        ),
        (
            "numbered list end",
            vec![
                Select(("before_num", 2), ("num1", 2)),
                Mark("ni", None, None),
            ],
        ),
        (
            "next visible numbered list",
            vec![
                Select(("before_num0", 2), ("before_num", 2)),
                Mark("ni", None, None),
            ],
        ),
        (
            "prev visible numbered list",
            vec![
                Select(("after_num", 2), ("tail0", 2)),
                Mark("ni", None, None),
            ],
        ),
        (
            "survivors from nested child",
            vec![
                Select(("tail0", 2), ("parent_p", 3)),
                Mark("ni", None, None),
            ],
        ),
    ];
    for (name, steps) in ineligible_endpoints {
        let (incremental, cold, shown) = run_both(ineligible_endpoints_doc, &steps);
        assert_eq!(
            shown,
            ShownPreedit::Page,
            "{name}: must fail closed to Page"
        );
        assert_eq!(incremental, cold, "{name}: incremental vs cold");
    }

    // 1a. Ineligible intermediate blocks must be rejected by is_range_preedit_intermediate.
    let ineligible_mids: [(&str, fn() -> BlockSpec); 4] = [
        ("intermediate heading", || BlockSpec::Paragraph {
            paragraph_type: ParagraphType::H2,
            text: "Mid heading".into(),
        }),
        ("intermediate numbered list", || BlockSpec::List {
            list_type: ListType::Numbered,
            text: "Mid numbered".into(),
            checked: false,
            order: Some(1),
        }),
        ("intermediate table", || BlockSpec::Table {
            rows: vec![vec!["cell".into()]],
        }),
        ("intermediate empty callout", || BlockSpec::Callout {
            icon: String::new(),
            background_color: None,
        }),
    ];
    for (name, make_mid) in ineligible_mids {
        let steps = [Select(("s0", 2), ("e0", 2)), Mark("ni", None, None)];
        let (incremental, cold, shown) =
            run_both(|| ineligible_intermediate_doc(make_mid()), &steps);
        assert_eq!(
            shown,
            ShownPreedit::Page,
            "{name}: must fail closed to Page"
        );
        assert_eq!(incremental, cold, "{name}: incremental vs cold");
    }

    // 1b. Non-text end (Divider) must be rejected by the endpoint predicate directly.
    let div_node = BlockNode {
        id: "div1".into(),
        flavour: "affine:divider".into(),
        version: None,
        content: BlockContent::Divider,
        props: BTreeMap::new(),
        children: Vec::new(),
    };
    assert!(
        !is_range_preedit_text_endpoint(&div_node),
        "non-text end divider must be rejected"
    );

    // 2. Under a genuinely collapsed heading (prop:collapsed=true) must fail closed.
    let view = Headless::open(heading_cross_block_doc());
    view.frame();
    assert!(
        view.run(|view, _, _| view
            .flow_layout()
            .expect("layout")
            .block("under_h")
            .is_none()),
        "under_h must be hidden by collapsed heading before preedit"
    );
    apply(&view, &Select(("under_h", 0), ("under_h2", 2)));
    apply(&view, &Mark("ni", None, None));
    view.frame();
    let shown = view.run(|view, _, _| view.shown_preedit.clone());
    assert_eq!(shown, ShownPreedit::Page);

    // 3. Pre-existing dirty_text before None -> Range must skip hide-range splice and fall back
    //    to FlowPass::flow skip (still 0 snapshot clones and exact layout parity).
    let view = Headless::open(cross_block_doc());
    apply(&view, &Select(("code0", 4), ("end1", 6)));
    view.frame();
    let before_hits = PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS.with(Cell::get);
    let before_clones = PAGE_SNAPSHOT_CLONES.with(Cell::get);
    view.run(|view, w, cx| {
        // Inject dirty_text on an unrelated block without framing first.
        view.dirty_text
            .get_or_insert_with(Default::default)
            .insert("tail0".into());
        view.replace_and_mark_text_in_range(None, "ni", None, w, cx);
    });
    view.frame();
    assert_eq!(
        PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS.with(Cell::get) - before_hits,
        0,
        "pre-existing dirty_text must bypass hide-range splice"
    );
    assert_eq!(
        PAGE_SNAPSHOT_CLONES.with(Cell::get) - before_clones,
        0,
        "FlowPass::flow skip fallback still clones 0 snapshots"
    );
    let (inc, cold) = view.run(|view, w, cx| {
        let inc = observed(view, w, cx);
        view.layout = None;
        view.flow = crate::block_flow::BlockFlow::new();
        let geometry = view.current_page_geometry(f32::from(w.viewport_size().width));
        assert!(view.ensure_layout(geometry.column_width, w).is_some());
        (inc, observed(view, w, cx))
    });
    assert_eq!(inc, cold, "dirty_text fallback matches cold layout");

    // 4. Preceding genuinely collapsed heading closed by h_next still allows hide-range splice.
    let view = Headless::open(heading_cross_block_doc());
    view.frame();
    assert!(
        view.run(|view, _, _| view
            .flow_layout()
            .expect("layout")
            .block("under_h")
            .is_none()),
        "under_h must be hidden by collapsed heading before splicing code0..end1"
    );
    apply(&view, &Select(("code0", 4), ("end1", 6)));
    view.frame();
    let before_hits = PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS.with(Cell::get);
    let before_clones = PAGE_SNAPSHOT_CLONES.with(Cell::get);
    apply(&view, &Mark("ni", None, None));
    view.frame();
    assert_eq!(
        PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS.with(Cell::get) - before_hits,
        1,
        "closed preceding collapsed heading still splices"
    );
    assert_eq!(PAGE_SNAPSHOT_CLONES.with(Cell::get) - before_clones, 0);
    let (inc, cold) = view.run(|view, w, cx| {
        let inc = observed(view, w, cx);
        view.layout = None;
        view.flow = crate::block_flow::BlockFlow::new();
        let geometry = view.current_page_geometry(f32::from(w.viewport_size().width));
        assert!(view.ensure_layout(geometry.column_width, w).is_some());
        (inc, observed(view, w, cx))
    });
    assert_eq!(inc, cold, "preceding collapsed heading matches cold layout");

    // 5. Same-frame extra_dirty (untracked image revision bump) bypasses hide-range splice.
    let view = Headless::open(cross_block_doc());
    apply(&view, &Select(("code0", 4), ("end1", 6)));
    view.frame();
    let before_hits = PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS.with(Cell::get);
    let before_clones = PAGE_SNAPSHOT_CLONES.with(Cell::get);
    view.run(|view, w, cx| {
        view.images.mark_missing("untracked-img".into());
        let _ = view.images.take_dirty_sources();
        view.replace_and_mark_text_in_range(None, "ni", None, w, cx);
    });
    view.frame();
    assert_eq!(
        PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS.with(Cell::get) - before_hits,
        0,
        "extra_dirty must bypass hide-range splice"
    );
    assert_eq!(PAGE_SNAPSHOT_CLONES.with(Cell::get) - before_clones, 0);
}
