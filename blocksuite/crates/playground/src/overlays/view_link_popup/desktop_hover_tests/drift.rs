use std::{cell::RefCell, rc::Rc};

use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::EntityInputHandler;
use y_octo::{Any, TextAttributes};

use crate::{
    PlaygroundMode, PlaygroundOptions, PlaygroundView,
    directory::EditorDocMode,
    editor_session::{DocPoint, DocumentSelection},
    overlays::{
        LinkPopupAction, OVERLAY_MOTION_MS, OpenDocRequest, OverlayEvent, ReferenceOpenMode,
    },
};

use super::{ARCH, Desktop, LinkPopupTarget, OPEN, SYNC};

/// What happens to paragraph `p` between the hover and the action.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Drift {
    /// Text goes in before the references, and no frame shows it yet.
    Insert,
    /// An input method composes before the references, so the painted offsets are ahead of the
    /// document.
    Compose,
    /// This many UTF-16 units go away from the start of the first reference, and no frame
    /// shows it yet.
    Delete(u64),
}

#[derive(Debug, PartialEq)]
struct DriftResult {
    opened: Vec<OpenDocRequest>,
    copied: Option<String>,
    menu: bool,
    popup: bool,
    prompt: bool,
    /// Whether paragraph `p` still refers to each of the target blocks.
    kept: [bool; 2],
}

/// The mark of a reference to `block` in `doc-sync`.
pub(super) fn reference_to_block(block: &str) -> TextAttributes {
    let params = y_octo::AHashMap::from_iter([
        ("mode".to_owned(), Any::String("page".into())),
        (
            "blockIds".to_owned(),
            Any::Array(vec![Any::String(block.into())]),
        ),
    ]);
    let reference = y_octo::AHashMap::from_iter([
        ("type".to_owned(), Any::String("LinkedPage".into())),
        ("pageId".to_owned(), Any::String(SYNC.into())),
        ("params".to_owned(), Any::Object(Box::new(params))),
    ]);
    TextAttributes::from([("reference".into(), Any::Object(Box::new(reference)))])
}

/// Whether the text of paragraph `id` has a reference to `block`.
fn refers_to(v: &PlaygroundView, id: &str, block: &str) -> bool {
    let (_, json) = v.page().unwrap().read_editable_text(id).unwrap();
    json.to_string().contains(block)
}

/// Hover the first of the references at 4 and 7 to `doc-sync`, apply `drift`, and run `action`.
/// `blocks` gives the target block of each reference.
fn act_after_drift(drift: Drift, blocks: [&str; 2], action: LinkPopupAction) -> DriftResult {
    let desktop = Desktop::open_with_references("See  xx here", &[(4, None), (7, None)]);
    let opened = Rc::new(RefCell::new(Vec::new()));
    let sink = opened.clone();
    desktop.editor(|v, w, cx| {
        v.set_open_doc_handler(move |request, _, _| sink.borrow_mut().push(request));
        let page = v.state.workspace.page_mut(ARCH).unwrap();
        for (offset, block) in [4, 7].into_iter().zip(blocks) {
            let mark = reference_to_block(block);
            page.format_text("p", "prop:text", offset, 1, mark, 4)
                .unwrap();
        }
        v.refresh_document();
        if drift == Drift::Compose {
            v.select_document_range(DocumentSelection::caret(DocPoint::new("p", 0)), w, cx);
            v.replace_and_mark_text_in_range(None, "abc", None, w, cx);
        }
        cx.notify();
    });
    desktop.frame();
    let painted = if drift == Drift::Compose { 7 } else { 4 };
    let chip = desktop.target_point_at(painted);
    assert!(desktop.open_hover(chip).elements.contains_key(OPEN));
    desktop.editor(|v, w, cx| {
        let popup = v.overlays.link_popup().unwrap();
        assert!(popup.from_hover);
        assert!(matches!(
            &popup.target,
            LinkPopupTarget::Reference { utf16_offset, .. } if *utf16_offset as u64 == painted
        ));
        cx.write_to_clipboard(ui::ClipboardItem::new_string("before".into()));
        let page = v.state.workspace.page_mut(ARCH).unwrap();
        match drift {
            Drift::Insert => {
                page.insert_text("p", "prop:text", 0, "a", 5).unwrap();
                v.refresh_document();
            }
            Drift::Delete(length) => {
                page.remove_text("p", "prop:text", 4, length, 5).unwrap();
                v.refresh_document();
            }
            Drift::Compose => {}
        }
        v.dispatch_overlay(OverlayEvent::LinkPopupAction(action), w, cx);
        DriftResult {
            opened: opened.take(),
            copied: cx.read_from_clipboard().and_then(|item| item.text()),
            menu: v.overlays.is_link_open_menu_open(),
            popup: v.overlays.link_popup().is_some(),
            prompt: v.overlays.bookmark_prompt().is_some(),
            kept: blocks.map(|block| refers_to(v, "p", block)),
        }
    })
}

#[test]
fn drifted_reference_hover_acts_on_its_reference_and_refuses_writes_without_it() {
    use LinkPopupAction as Action;
    let blocks = ["b-1", "b-2"];
    // When the hovered reference to `b-1` is gone, every action closes the popup and does
    // nothing even when another reference to the same document stays in the block.
    for (drift, block) in [
        (Drift::Insert, Some("b-1")),
        // The painted offset of the first reference is the document offset of the second.
        (Drift::Compose, Some("b-1")),
        // Only the reference to `b-2` stays, at another offset or at the hovered one.
        (Drift::Delete(1), None),
        (Drift::Delete(3), None),
    ] {
        let case = format!("{drift:?}");
        let present = [block.is_some(), true];
        for (action, open_mode) in [
            (Action::Open, ReferenceOpenMode::ActiveView),
            (Action::OpenInNewTab, ReferenceOpenMode::NewTab),
            (Action::OpenInSplitView, ReferenceOpenMode::SplitView),
            (Action::OpenInCenterPeek, ReferenceOpenMode::CenterPeek),
        ] {
            let result = act_after_drift(drift, blocks, action);
            let expected_opened = block
                .map(|id| OpenDocRequest {
                    doc_id: SYNC.into(),
                    mode: Some(EditorDocMode::Page),
                    block_ids: vec![id.to_owned()],
                    element_ids: Vec::new(),
                    open_mode,
                })
                .into_iter()
                .collect::<Vec<_>>();
            assert_eq!(result.opened, expected_opened, "{case} {action:?}");
            assert!(!result.popup && result.kept == present, "{case} {action:?}");
        }
        let copied = act_after_drift(drift, blocks, Action::Copy);
        assert!(!copied.popup && copied.kept == present, "{case} Copy");
        let copied_text = copied.copied.unwrap();
        if let Some(id) = block {
            let query = format!("?mode=page&blockIds={id}");
            assert!(
                copied_text.starts_with("https://")
                    && copied_text.ends_with(&format!("/{SYNC}{query}")),
                "{case}: {copied_text}"
            );
        } else {
            assert_eq!(copied_text, "before", "{case}: {copied_text}");
        }
        let menu = act_after_drift(drift, blocks, Action::ToggleOpenMenu);
        assert_eq!(menu.menu, block.is_some(), "{case}");
        assert_eq!(menu.popup, block.is_some(), "{case}");
        assert_eq!(menu.kept, present, "{case}");
        let alias = act_after_drift(drift, blocks, Action::EditAlias);
        assert!(!alias.popup && alias.kept == present, "{case}");
        assert_eq!(alias.prompt, block.is_some(), "{case}");
        for action in [Action::Unlink, Action::ConvertToCard] {
            let result = act_after_drift(drift, blocks, action);
            assert!(!result.popup && !result.prompt, "{case} {action:?}");
            assert_eq!(result.kept, [false, true], "{case} {action:?}");
        }
    }
}

#[test]
fn deleted_reference_hover_closes_its_popup_without_an_action() {
    use LinkPopupAction as Action;
    for action in [
        Action::Open,
        Action::OpenInCenterPeek,
        Action::Copy,
        Action::ToggleOpenMenu,
        Action::EditAlias,
        Action::Unlink,
    ] {
        let closed = DriftResult {
            opened: Vec::new(),
            copied: Some("before".into()),
            menu: false,
            popup: false,
            prompt: false,
            kept: [false; 2],
        };
        let result = act_after_drift(Drift::Delete(4), ["b-1", "b-2"], action);
        assert_eq!(result, closed, "{action:?}");
    }
}

/// A composition that puts `text` in the range between two `(block, offset)` points.
#[derive(Clone, Copy, Debug)]
pub(super) struct Composition {
    pub(super) from: (&'static str, u64),
    pub(super) to: (&'static str, u64),
    pub(super) text: &'static str,
}

impl Composition {
    pub(super) fn at(offset: u64, text: &'static str) -> Self {
        Self {
            from: ("p", offset),
            to: ("p", offset),
            text,
        }
    }
}

/// A view with `text` in paragraph `p` and `"  tail"` in paragraph `q`. Each
/// `(block, offset, length, mark)` goes on the text before `composition` starts. Edgeless mode
/// edits the note of the paragraphs.
pub(super) fn open_composed(
    text: &str,
    marks: &[(&str, u64, u64, TextAttributes)],
    composition: Option<Composition>,
    mode: PlaygroundMode,
) -> Desktop {
    let desktop = Desktop::open_with_references(text, &[]);
    desktop.editor(|v, _, cx| {
        let page = v.state.workspace.page_mut(ARCH).unwrap();
        let spec = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "  tail".into(),
        };
        page.add_block("q", spec, Some("note"), None, 4).unwrap();
        for (block, offset, length, mark) in marks {
            page.format_text(block, "prop:text", *offset, *length, mark.clone(), 4)
                .unwrap();
        }
        v.refresh_document();
        if mode == PlaygroundMode::Edgeless {
            v.set_mode_immediate(mode, cx);
            v.set_edgeless_camera(-200.0, -140.0, 1.0, cx);
        }
        cx.notify();
    });
    desktop.frame();
    if mode == PlaygroundMode::Edgeless {
        desktop.editor(|v, w, cx| assert!(v.edgeless_begin_inline_edit("note", w, cx)));
        desktop.frame();
    }
    desktop.editor(|v, w, cx| {
        if let Some(Composition { from, to, text }) = composition {
            let selection = DocumentSelection {
                anchor: DocPoint::new(from.0, from.1),
                focus: DocPoint::new(to.0, to.1),
            };
            v.select_document_range(selection, w, cx);
            v.replace_and_mark_text_in_range(None, text, None, w, cx);
            assert!(v.editor.composing());
        }
        cx.notify();
    });
    desktop.frame();
    // A caret beside a reference opens a popup of its own. Close it, so that the next one
    // comes from the pointer.
    desktop.editor(|v, _, cx| {
        let now_ms = v.now_ms(cx);
        v.overlays.close_link_popup(now_ms);
        cx.notify();
    });
    desktop.advance(OVERLAY_MOTION_MS + 1.0);
    desktop
}

/// Hover the link or reference painted at `painted` in paragraph `p`.
pub(super) fn hover(desktop: &Desktop, painted: u64) {
    let chip = desktop.target_point_at(painted);
    assert!(desktop.open_hover(chip).elements.contains_key(OPEN));
    check_popup(desktop, painted, true);
}

/// Put the caret on the reference at `offset` in paragraph `p`, which opens its popup.
fn open_by_caret(desktop: &Desktop, offset: u64) {
    desktop.editor(|v, w, cx| {
        v.select_document_range(DocumentSelection::caret(DocPoint::new("p", offset)), w, cx);
    });
    desktop.advance(OVERLAY_MOTION_MS + 1.0);
    check_popup(desktop, offset, false);
}

/// Put the caret inside the link at 3 to 7 in paragraph `p`, which opens its popup.
fn open_by_caret_in_link(desktop: &Desktop) {
    desktop.editor(|v, w, cx| {
        v.select_document_range(DocumentSelection::caret(DocPoint::new("p", 5)), w, cx);
    });
    desktop.advance(OVERLAY_MOTION_MS + 1.0);
    check_popup(desktop, 3, false);
}

fn check_popup(desktop: &Desktop, offset: u64, from_hover: bool) {
    desktop.editor(|v, _, _| {
        let popup = v.overlays.link_popup().unwrap();
        assert_eq!(popup.from_hover, from_hover);
        let start = match &popup.target {
            LinkPopupTarget::Link { start_utf16, .. } => *start_utf16,
            LinkPopupTarget::Reference { utf16_offset, .. } => *utf16_offset,
        };
        assert_eq!(start as u64, offset);
    });
}

/// Run `action` of the open popup, and give whether the document changed.
pub(super) fn act(desktop: &Desktop, action: LinkPopupAction) -> bool {
    desktop.editor(|v, w, cx| {
        let before = v.page().unwrap().encode_update_v1().unwrap();
        v.dispatch_overlay(OverlayEvent::LinkPopupAction(action), w, cx);
        v.page().unwrap().encode_update_v1().unwrap() != before
    })
}

pub(super) fn hover_and_act(desktop: &Desktop, painted: u64, action: LinkPopupAction) -> bool {
    hover(desktop, painted);
    act(desktop, action)
}

/// What happens after the popup opens.
#[derive(Clone, Copy, Debug)]
enum Change {
    Nothing,
    /// A peer inserts the text at the start of the block.
    PeerInsert(&'static str, &'static str),
    CancelComposition,
    /// A peer deletes the first reference of paragraph `p`.
    PeerDelete,
    PeerDeleteAndUndo,
    /// A peer gives the first reference of paragraph `p` another target block.
    PeerRetarget,
}

fn apply(desktop: &Desktop, change: Change) {
    desktop.editor(|v, w, cx| {
        let page = v.state.workspace.page_mut(ARCH).unwrap();
        match change {
            Change::Nothing => return,
            Change::CancelComposition => {
                v.replace_and_mark_text_in_range(None, "", None, w, cx);
                assert!(!v.editor.composing());
                return;
            }
            Change::PeerInsert(block, text) => {
                page.insert_text(block, "prop:text", 0, text, 5).unwrap();
            }
            Change::PeerDelete => {
                page.remove_text("p", "prop:text", 0, 1, 5).unwrap();
            }
            Change::PeerDeleteAndUndo => {
                page.stop_capturing().unwrap();
                page.remove_text("p", "prop:text", 0, 1, 5).unwrap();
                page.undo().unwrap();
            }
            Change::PeerRetarget => {
                page.format_text("p", "prop:text", 0, 1, reference_to_block("b-9"), 5)
                    .unwrap();
            }
        }
        v.refresh_document();
        v.resolve_remote_selection(cx);
        cx.notify();
    });
}

/// The alias of the reference to `block` in paragraph `id`.
fn alias_of(v: &PlaygroundView, id: &str, block: &str) -> Option<Any> {
    let (text, _) = v.page().unwrap().read_editable_text(id).unwrap();
    text.delta.iter().find_map(|op| {
        let y_octo::TextDeltaOp::Insert {
            format: Some(format),
            ..
        } = op
        else {
            return None;
        };
        let Some(Any::Object(reference)) = format.get("reference") else {
            return None;
        };
        format!("{:?}", reference.get("params"))
            .contains(block)
            .then(|| reference.get("title").cloned())?
    })
}

/// Replace the text of the open prompt with an alias and submit it.
fn submit_alias(desktop: &Desktop) {
    desktop.editor(|v, w, cx| {
        let filled = v.overlays.bookmark_prompt().map(|prompt| {
            // The prompt opens with the title that the reference shows.
            0..prompt.input.text().encode_utf16().count()
        });
        v.replace_text_in_range(filled, "Alias", w, cx);
        v.dispatch_overlay(OverlayEvent::BookmarkApply, w, cx);
    });
}

#[test]
fn popup_actions_and_alias_prompt_follow_their_reference_through_a_change() {
    use LinkPopupAction as Action;
    let (page, edgeless) = (PlaygroundMode::Page, PlaygroundMode::Edgeless);
    let before = Some(Composition::at(0, " "));
    let between = Some(Composition::at(1, " "));
    // Paragraph `p` has only the references to `b-1` and `b-2`. After most changes, the document
    // has the other reference at the offset where the popup opened.
    for (mode, by_caret, composition, offset, change, target) in [
        (page, false, before, 1, Change::Nothing, "b-1"),
        (edgeless, false, before, 1, Change::Nothing, "b-1"),
        (page, false, None, 0, Change::PeerInsert("q", "a"), "b-1"),
        (page, false, before, 1, Change::PeerInsert("q", "a"), "b-1"),
        (
            page,
            false,
            between,
            2,
            Change::PeerInsert("p", "ab"),
            "b-2",
        ),
        (
            edgeless,
            false,
            between,
            2,
            Change::PeerInsert("p", "ab"),
            "b-2",
        ),
        (page, false, None, 1, Change::PeerInsert("p", "a"), "b-2"),
        (
            edgeless,
            false,
            None,
            1,
            Change::PeerInsert("p", "a"),
            "b-2",
        ),
        (page, true, None, 1, Change::PeerInsert("p", "a"), "b-2"),
        (page, false, before, 1, Change::CancelComposition, "b-1"),
    ] {
        for frame in [false, true] {
            let case = format!(
                "{mode:?} caret {by_caret} {composition:?} {change:?} frame {frame}: {target}"
            );
            let open = || {
                let marks = [("p", 0, "b-1"), ("p", 1, "b-2"), ("q", 0, "b-3")]
                    .map(|(block, offset, to)| (block, offset, 1, reference_to_block(to)));
                let desktop = open_composed("  ", &marks, composition, mode);
                if by_caret {
                    open_by_caret(&desktop, offset);
                } else {
                    hover(&desktop, offset);
                }
                desktop
            };
            let changed = || {
                let desktop = open();
                apply(&desktop, change);
                if frame {
                    desktop.frame();
                }
                desktop
            };
            let desktop = changed();
            let opened = Rc::new(RefCell::new(Vec::new()));
            let sink = opened.clone();
            desktop.editor(|v, _, _| {
                v.set_open_doc_handler(move |request, _, _| {
                    sink.borrow_mut().push(request.block_ids);
                });
            });
            assert!(!act(&desktop, Action::Open), "{case}");
            assert_eq!(*opened.borrow(), [[target]], "{case}");

            for action in [Action::Unlink, Action::ConvertToCard] {
                let desktop = changed();
                act(&desktop, action);
                desktop.editor(|v, _, _| {
                    assert!(v.overlays.link_popup().is_none(), "{case} {action:?}");
                    for (id, block) in [("p", "b-1"), ("p", "b-2"), ("q", "b-3")] {
                        assert_eq!(
                            refers_to(v, id, block),
                            block != target,
                            "{case} {action:?}: {block}"
                        );
                    }
                });
            }

            // The change can also come while the prompt is open.
            for change_first in [true, false] {
                if !change_first && matches!(change, Change::CancelComposition) {
                    continue;
                }
                let desktop = if change_first { changed() } else { open() };
                act(&desktop, Action::EditAlias);
                if !change_first {
                    apply(&desktop, change);
                    if frame {
                        desktop.frame();
                    }
                }
                submit_alias(&desktop);
                desktop.editor(|v, _, _| {
                    for (id, block) in [("p", "b-1"), ("p", "b-2"), ("q", "b-3")] {
                        let alias = (block == target).then(|| Any::String("Alias".into()));
                        assert_eq!(
                            alias_of(v, id, block),
                            alias,
                            "{case} change first {change_first}: {block}"
                        );
                    }
                });
            }
        }
    }
}

#[test]
fn popup_and_alias_prompt_write_nothing_without_their_reference() {
    use LinkPopupAction as Action;
    let content = |desktop: &Desktop| {
        desktop.editor(|v, _, _| v.page().unwrap().read_editable_text("p").unwrap().1)
    };
    // The reference to `b-2` follows directly, so it takes the place of a deleted `b-1`.
    let marks =
        [(0, "b-1"), (1, "b-2")].map(|(offset, to)| ("p", offset, 1, reference_to_block(to)));
    for mode in [PlaygroundMode::Page, PlaygroundMode::Edgeless] {
        for change in [
            Change::PeerDelete,
            Change::PeerDeleteAndUndo,
            Change::PeerRetarget,
        ] {
            for frame in [false, true] {
                let case = format!("{mode:?} {change:?} frame {frame}");
                for action in [Action::EditAlias, Action::Unlink, Action::ConvertToCard] {
                    let desktop = open_composed("  ", &marks, None, mode);
                    hover(&desktop, 0);
                    apply(&desktop, change);
                    if frame {
                        desktop.frame();
                        desktop.editor(|v, _, _| {
                            assert!(v.overlays.link_popup().is_none(), "{case}");
                        });
                    }
                    assert!(!act(&desktop, action), "{case} {action:?}");
                    desktop.editor(|v, _, _| {
                        assert!(v.overlays.link_popup().is_none(), "{case} {action:?}");
                        assert!(v.overlays.bookmark_prompt().is_none(), "{case} {action:?}");
                    });
                }
                let desktop = open_composed("  ", &marks, None, mode);
                hover(&desktop, 0);
                act(&desktop, Action::EditAlias);
                apply(&desktop, change);
                if frame {
                    desktop.frame();
                }
                let before = content(&desktop);
                submit_alias(&desktop);
                assert_eq!(content(&desktop), before, "{case}");
            }
        }
    }
}

#[test]
fn link_unlink_clears_the_whole_link_after_a_peer_edit() {
    const URL: &str = "https://example.com/doc";
    let link = |url: &str| TextAttributes::from([("link".into(), Any::String(url.into()))]);
    // The text is `"go link end"`. A peer inserts, types over a character of the link, or gives
    // the start of the link another URL.
    for by_caret in [true, false] {
        for frame in [false, true] {
            for edit in 0..4 {
                let case = format!("caret {by_caret}, frame {frame}, edit {edit}");
                let marks = [("p", 3, 4, link(URL))];
                let desktop = open_composed("go link end", &marks, None, PlaygroundMode::Page);
                if by_caret {
                    open_by_caret_in_link(&desktop);
                } else {
                    hover(&desktop, 3);
                }
                let other = "https://example.org/other";
                desktop.editor(|v, _, cx| {
                    let page = v.state.workspace.page_mut(ARCH).unwrap();
                    let mut type_over = |at| {
                        page.insert_text("p", "prop:text", at + 1, "X", 5).unwrap();
                        page.format_text("p", "prop:text", at + 1, 1, link(URL), 5)
                            .unwrap();
                        page.remove_text("p", "prop:text", at, 1, 5).unwrap();
                    };
                    match edit {
                        0 => {
                            page.insert_text("p", "prop:text", 0, "abc", 5).unwrap();
                        }
                        1 => type_over(3),
                        2 => type_over(6),
                        _ => {
                            page.format_text("p", "prop:text", 3, 2, link(other), 5)
                                .unwrap();
                        }
                    }
                    v.refresh_document();
                    v.resolve_remote_selection(cx);
                    cx.notify();
                });
                if frame {
                    desktop.frame();
                }
                assert!(act(&desktop, LinkPopupAction::Unlink), "{case}");
                desktop.editor(|v, _, _| {
                    let (_, json) = v.page().unwrap().read_editable_text("p").unwrap();
                    let json = json.to_string();
                    assert!(!json.contains(URL), "{case}: {json}");
                    assert_eq!(json.contains(other), edit == 3, "{case}: {json}");
                });
            }
        }
    }
}

#[test]
fn alias_prompt_and_its_anchor_end_with_the_prompt_or_the_page() {
    let marks =
        [(0, "b-1"), (1, "b-2")].map(|(offset, to)| ("p", offset, 1, reference_to_block(to)));
    for switch_page in [true, false] {
        let desktop = open_composed("  ", &marks, None, PlaygroundMode::Page);
        hover(&desktop, 0);
        act(&desktop, LinkPopupAction::EditAlias);
        desktop.editor(|v, w, cx| {
            assert!(v.overlays.bookmark_prompt().is_some());
            if switch_page {
                v.state.workspace.create_page(SYNC, "Sync", 6).unwrap();
                v.switch_active_page(SYNC, Some(w), false, cx);
            } else {
                let now_ms = v.now_ms(cx);
                v.overlays.close_bookmark_prompt_at(now_ms);
            }
            assert!(v.overlays.bookmark_prompt().is_none());
            let read = |v: &PlaygroundView| {
                let page = v.state.workspace.page(ARCH).unwrap();
                page.encode_update_v1().unwrap()
            };
            let before = read(v);
            v.dispatch_overlay(OverlayEvent::BookmarkApply, w, cx);
            assert_eq!(read(v), before, "switch page {switch_page}");
        });
    }
}

#[test]
fn read_only_page_hover_opens_the_block_of_the_reference() {
    let options = PlaygroundOptions {
        hide_chrome: true,
        page_readonly: true,
        ..Default::default()
    };
    let desktop = Desktop::open_with(options, "LinkedPage", "See  here", &[(4, None)], &[]);
    let opened = Rc::new(RefCell::new(Vec::new()));
    let sink = opened.clone();
    desktop.editor(|v, _, cx| {
        v.set_open_doc_handler(move |request, _, _| sink.borrow_mut().push(request.block_ids));
        let page = v.state.workspace.page_mut(ARCH).unwrap();
        page.format_text("p", "prop:text", 4, 1, reference_to_block("b-1"), 4)
            .unwrap();
        v.refresh_document();
        cx.notify();
    });
    desktop.frame();
    assert!(!hover_and_act(&desktop, 4, LinkPopupAction::Open));
    assert_eq!(*opened.borrow(), [["b-1"]]);
}

#[test]
fn caret_popup_acts_on_its_reference_after_one_frame_and_after_a_peer_insert() {
    let marks =
        [(0, "b-1"), (1, "b-2")].map(|(offset, to)| ("p", offset, 1, reference_to_block(to)));
    let open_second = || {
        let desktop = open_composed("   here", &marks, None, PlaygroundMode::Page);
        // The popup is already opaque when it moves to the second reference, so no fade asks
        // for another frame.
        open_by_caret(&desktop, 0);
        desktop.editor(|v, w, cx| {
            v.select_document_range(DocumentSelection::caret(DocPoint::new("p", 1)), w, cx);
        });
        desktop.frame();
        check_popup(&desktop, 1, false);
        desktop
    };
    for peer_insert in [false, true] {
        let desktop = open_second();
        let opened = Rc::new(RefCell::new(Vec::new()));
        let sink = opened.clone();
        desktop.editor(|v, _, _| {
            v.set_open_doc_handler(move |request, _, _| sink.borrow_mut().push(request.block_ids));
            if peer_insert {
                let page = v.state.workspace.page_mut(ARCH).unwrap();
                page.insert_text("p", "prop:text", 0, "a", 5).unwrap();
                v.refresh_document();
            }
        });
        assert!(!act(&desktop, LinkPopupAction::Open));
        assert_eq!(*opened.borrow(), [["b-2"]], "peer insert {peer_insert}");
    }
    let desktop = open_second();
    assert!(act(&desktop, LinkPopupAction::Unlink));
    desktop.editor(|v, _, _| {
        let (_, json) = v.page().unwrap().read_editable_text("p").unwrap();
        let json = json.to_string();
        assert!(json.contains("b-1") && !json.contains("b-2"), "{json}");
    });
}
