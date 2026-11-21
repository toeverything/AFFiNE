use std::{cell::RefCell, rc::Rc};

use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use y_octo::{Any, TextAttributes};

use crate::{PlaygroundMode, overlays::LinkPopupAction};

use super::{
    ARCH, LinkPopupTarget, SYNC,
    drift::{act, hover, open_composed, reference_to_block},
    reference_at,
};

#[test]
fn reference_anchor_survives_redo_unrelated_format_split_and_merge() {
    #[derive(Clone, Copy, Debug)]
    enum Edit {
        Redo,
        UnrelatedFormat,
        SplitAfter,
        MergeNext,
    }
    for edit in [
        Edit::Redo,
        Edit::UnrelatedFormat,
        Edit::SplitAfter,
        Edit::MergeNext,
    ] {
        let marks = [("p", 4, 1, reference_to_block("b-1"))];
        let desktop = open_composed("See  here", &marks, None, PlaygroundMode::Page);
        let opened = Rc::new(RefCell::new(Vec::new()));
        let sink = opened.clone();
        desktop.editor(|v, _, _| {
            v.set_open_doc_handler(move |request, _, _| sink.borrow_mut().push(request.block_ids));
        });
        hover(&desktop, 4);
        desktop.editor(|v, w, cx| {
            match edit {
                Edit::Redo => {
                    let page = v.state.workspace.page_mut(ARCH).unwrap();
                    page.stop_capturing().unwrap();
                    page.insert_text("p", "prop:text", 0, "xx", 5).unwrap();
                    v.refresh_document();
                    v.history(false, w, cx).unwrap();
                    v.history(true, w, cx).unwrap();
                }
                Edit::UnrelatedFormat => {
                    let page = v.state.workspace.page_mut(ARCH).unwrap();
                    let bold = TextAttributes::from([("bold".into(), Any::True)]);
                    page.format_text("p", "prop:text", 0, 3, bold, 5).unwrap();
                    v.refresh_document();
                }
                Edit::SplitAfter => {
                    let page = v.state.workspace.page_mut(ARCH).unwrap();
                    let spec = BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    };
                    page.split_text_block("p", "p-tail", 6, spec, 5).unwrap();
                    v.refresh_document();
                }
                Edit::MergeNext => {
                    let page = v.state.workspace.page_mut(ARCH).unwrap();
                    page.insert_text("q", "prop:text", 0, "!", 5).unwrap();
                    page.merge_with_previous_text_block("p", "q", "note", 6)
                        .unwrap();
                    v.refresh_document();
                }
            }
            cx.notify();
        });
        assert!(!act(&desktop, LinkPopupAction::Open), "{edit:?}");
        assert_eq!(*opened.borrow(), [["b-1"]], "{edit:?}");
    }
}

#[test]
fn adjacent_identical_references_resolve_both_offsets() {
    let marks = [("p", 0, 2, reference_to_block("b-same"))];
    let desktop = open_composed("  end", &marks, None, PlaygroundMode::Page);
    desktop.editor(|v, _, _| {
        let (rich, _) = v.page().unwrap().read_editable_text("p").unwrap();
        for offset in [0, 1] {
            assert_eq!(
                reference_at(&rich, offset),
                Some((offset, SYNC.into())),
                "reference_entry_at must return offset {offset} inside merged run"
            );
            let target = v.reference_popup_target(&rich, "p", offset, SYNC);
            assert!(
                matches!(
                    target,
                    Some(LinkPopupTarget::Reference { utf16_offset, .. }) if utf16_offset == offset
                ),
                "offset {offset}: {target:?}"
            );
        }
    });
}

#[test]
fn link_anchor_requires_surviving_endpoint_to_keep_its_url() {
    const URL: &str = "https://example.com/doc";
    const OTHER: &str = "https://example.org/other";
    let link = |url: &str| TextAttributes::from([("link".into(), Any::String(url.into()))]);
    for delete_last in [false, true] {
        let marks = [("p", 3, 4, link(URL))];
        let desktop = open_composed("go link end", &marks, None, PlaygroundMode::Page);
        hover(&desktop, 3);
        desktop.editor(|v, _, _| {
            let page = v.state.workspace.page_mut(ARCH).unwrap();
            page.format_text("p", "prop:text", 3, 1, link(OTHER), 5)
                .unwrap();
            if delete_last {
                page.remove_text("p", "prop:text", 6, 1, 5).unwrap();
            } else {
                page.format_text("p", "prop:text", 6, 1, link(OTHER), 5)
                    .unwrap();
            }
            v.refresh_document();
        });
        assert!(
            !act(&desktop, LinkPopupAction::Unlink),
            "delete_last={delete_last}"
        );
        desktop.editor(|v, _, _| {
            assert!(v.overlays.link_popup().is_none());
            let (_, json) = v.page().unwrap().read_editable_text("p").unwrap();
            assert!(
                json.to_string().contains(URL),
                "delete_last={delete_last}: middle keeps URL"
            );
        });
    }
}

#[test]
fn edgeless_readonly_blocks_popup_writes_and_closes_reference_alias_prompt() {
    let marks = [("p", 0, 1, reference_to_block("b-1"))];
    let desktop = open_composed("  end", &marks, None, PlaygroundMode::Edgeless);
    hover(&desktop, 0);
    act(&desktop, LinkPopupAction::EditAlias);
    desktop.editor(|v, w, cx| {
        assert!(v.overlays.bookmark_prompt().is_some());
        v.set_edgeless_readonly(true, w, cx);
        assert!(v.overlays.bookmark_prompt().is_none());
    });
    for action in [
        LinkPopupAction::EditAlias,
        LinkPopupAction::Unlink,
        LinkPopupAction::ConvertToCard,
    ] {
        desktop.editor(|v, _, _| {
            v.open_link_popup(
                LinkPopupTarget::Reference {
                    block_id: "p".into(),
                    utf16_offset: 0,
                    page_id: SYNC.into(),
                    title: "Sync".into(),
                    can_convert: true,
                    can_embed: true,
                },
                Some(0),
                false,
                0.0,
            );
        });
        assert!(!act(&desktop, action), "{action:?}");
        desktop.editor(|v, _, _| {
            assert!(v.overlays.link_popup().is_none(), "{action:?}");
            assert!(v.overlays.bookmark_prompt().is_none(), "{action:?}");
            let (_, json) = v.page().unwrap().read_editable_text("p").unwrap();
            assert!(json.to_string().contains("b-1"), "{action:?}");
        });
    }
}

#[test]
fn link_anchor_expands_left_when_first_char_deleted_and_same_url_inserted_before() {
    const URL: &str = "https://example.com/doc";
    let link = TextAttributes::from([("link".into(), Any::String(URL.into()))]);
    let marks = [("p", 3, 4, link.clone())];
    let desktop = open_composed("go link end", &marks, None, PlaygroundMode::Page);
    hover(&desktop, 3);
    desktop.editor(|v, _, _| {
        let page = v.state.workspace.page_mut(ARCH).unwrap();
        // Delete original first char `'l'` and insert same-URL prefix `"XX"` before `'i'`.
        page.remove_text("p", "prop:text", 3, 1, 5).unwrap();
        page.insert_text("p", "prop:text", 3, "XX", 6).unwrap();
        page.format_text("p", "prop:text", 3, 2, link.clone(), 7)
            .unwrap();
        v.refresh_document();
    });
    assert!(act(&desktop, LinkPopupAction::Unlink));
    desktop.editor(|v, _, _| {
        let (text, json) = v.page().unwrap().read_editable_text("p").unwrap();
        assert_eq!(text.plain, "go XXink end");
        assert!(
            !json.to_string().contains(URL),
            "left-expanded same-URL prefix must be unlinked: {json}"
        );
    });
}

#[test]
fn page_readonly_closes_write_overlays_and_edgeless_readonly_updates_link_read_key() {
    let marks = [("p", 0, 1, reference_to_block("b-1"))];
    // 1. Page mode: set_page_readonly(true) symmetrically closes write overlays.
    let desktop = open_composed("  end", &marks, None, PlaygroundMode::Page);
    hover(&desktop, 0);
    act(&desktop, LinkPopupAction::EditAlias);
    desktop.editor(|v, _, cx| {
        assert!(v.overlays.bookmark_prompt().is_some());
        v.set_page_readonly(true, cx);
        assert!(v.overlays.bookmark_prompt().is_none());

        v.set_page_readonly(false, cx);
        v.overlays.open_equation_editor(
            blocksuite_editor::overlays::EquationTarget::Block {
                block_id: "p".into(),
            },
            "x^2".into(),
            100.0,
        );
        assert!(v.overlays.equation_editor().is_some());
        v.set_page_readonly(true, cx);
        assert!(v.overlays.equation_editor().is_none());

        v.set_page_readonly(false, cx);
        v.open_link_popup(
            LinkPopupTarget::Reference {
                block_id: "p".into(),
                utf16_offset: 0,
                page_id: SYNC.into(),
                title: "Sync".into(),
                can_convert: true,
                can_embed: true,
            },
            Some(0),
            false,
            100.0,
        );
        assert!(v.overlays.link_popup().is_some());
        v.set_page_readonly(true, cx);
        assert!(v.overlays.link_popup().is_none());
    });

    // Also verify link_field closes on set_page_readonly(true).
    let link = TextAttributes::from([("link".into(), Any::String("https://a.test".into()))]);
    let link_marks = [("p", 0, 4, link)];
    let link_desktop = open_composed("link end", &link_marks, None, PlaygroundMode::Page);
    hover(&link_desktop, 0);
    act(&link_desktop, LinkPopupAction::Edit);
    link_desktop.editor(|v, _, cx| {
        assert!(v.overlays.link_field().is_some());
        v.set_page_readonly(true, cx);
        assert!(v.overlays.link_field().is_none());
    });

    // 2. Edgeless mode: link_read_key().readonly tracks edgeless_readonly when page_readonly=false.
    let edgeless = open_composed("  end", &marks, None, PlaygroundMode::Edgeless);
    edgeless.editor(|v, _, _| {
        assert!(!v.page_readonly());
        let before = v.link_read_key().expect("edgeless link_read_key before");
        v.edgeless_readonly = true;
        let after = v.link_read_key().expect("edgeless link_read_key after");
        assert!(
            before != after,
            "edgeless_readonly must change LinkReadKey::readonly to match actions.rs"
        );
    });
}
