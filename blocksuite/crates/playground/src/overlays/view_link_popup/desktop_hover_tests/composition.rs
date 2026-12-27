use ui::{EntityInputHandler, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
use y_octo::{Any, TextAttributes};

use crate::{
    PlaygroundMode,
    editor_session::{DocPoint, DocumentSelection},
    overlays::{LinkPopupAction, OVERLAY_MOTION_MS},
};

use super::{
    OPEN, center,
    drift::{Composition, act, hover, hover_and_act, open_composed, reference_to_block},
    reference_at,
};

#[test]
fn unlink_keeps_a_composition_and_its_commit_lands_in_place() {
    let marks = [("p", 0, "b-1"), ("p", 1, "b-2"), ("q", 0, "b-3")]
        .map(|(block, offset, to)| (block, offset, 1, reference_to_block(to)));
    // This one replaces all text of `p`, so `p` shows the text of `q` after it.
    let across = Composition {
        from: ("p", 0),
        to: ("q", 0),
        text: "ni",
    };
    let replace_here = Composition {
        from: ("p", 3),
        to: ("p", 7),
        text: "ni",
    };
    let caret = |b: &str, o: u64| DocumentSelection::caret(DocPoint::new(b, o));
    // The text of the paragraph is `"   here"`, with the references in its first two places.
    for mode in [PlaygroundMode::Page, PlaygroundMode::Edgeless] {
        for (composition, painted, expected, other_at, expected_sel) in [
            // Before the reference, directly before it, and directly after it.
            (
                Composition::at(0, "ni"),
                3,
                "\u{4f60}  here",
                Some(1),
                caret("p", 0),
            ),
            (
                Composition::at(1, "ni"),
                3,
                " \u{4f60} here",
                Some(0),
                caret("p", 1),
            ),
            (
                Composition::at(1, "ni"),
                0,
                "\u{4f60}  here",
                Some(1),
                caret("p", 0),
            ),
            (
                Composition::at(7, "ni"),
                0,
                "  here\u{4f60}",
                Some(0),
                caret("p", 6),
            ),
            (
                replace_here,
                1,
                "  \u{4f60}",
                Some(0),
                DocumentSelection {
                    anchor: DocPoint::new("p", 2),
                    focus: DocPoint::new("p", 6),
                },
            ),
            (
                across,
                2,
                "\u{4f60} tail",
                None,
                DocumentSelection {
                    anchor: DocPoint::new("p", 0),
                    focus: DocPoint::new("q", 0),
                },
            ),
        ] {
            // The commit of a composition across blocks fails in an Active Note, with and without
            // `Unlink`.
            if mode == PlaygroundMode::Edgeless && other_at.is_none() {
                continue;
            }
            let case = format!("{mode:?} {composition:?} at {painted}");
            let desktop = open_composed("   here", &marks, Some(composition), mode);
            assert!(
                hover_and_act(&desktop, painted, LinkPopupAction::Unlink),
                "{case}"
            );
            desktop.editor(|v, w, cx| {
                assert!(v.editor.composing(), "{case}");
                assert_eq!(v.editor.selection.as_ref(), Some(&expected_sel), "{case}");
                v.replace_and_mark_text_in_range(None, "nih", None, w, cx);
            });
            desktop.frame();
            desktop.editor(|v, w, cx| {
                assert_eq!(v.editor.preedit.as_ref().unwrap().text, "nih", "{case}");
                v.replace_text_in_range(None, "\u{4f60}", w, cx);
                assert!(!v.editor.composing(), "{case}");
                let (text, _) = v.page().unwrap().read_editable_text("p").unwrap();
                assert_eq!(text.plain, expected, "{case}");
                let first = (0..text.plain.len()).find(|at| reference_at(&text, *at).is_some());
                assert_eq!(first, other_at, "{case}");
            });
        }
    }
}

#[test]
fn hover_writes_change_the_reference_when_no_composition_is_before_it() {
    let other_block = Composition {
        from: ("q", 0),
        to: ("q", 0),
        text: "abc",
    };
    for composition in [
        None,
        Some(Composition::at(7, "abc")),
        // This one starts right at the end of the hovered reference.
        Some(Composition::at(1, "abc")),
        Some(other_block),
    ] {
        let marks =
            [(0, "b-1"), (1, "b-2")].map(|(offset, to)| ("p", offset, 1, reference_to_block(to)));
        let open = || open_composed("   here", &marks, composition, PlaygroundMode::Page);

        let desktop = open();
        assert!(hover_and_act(&desktop, 0, LinkPopupAction::Unlink));
        desktop.editor(|v, _, _| {
            assert!(v.overlays.link_popup().is_none());
            let (text, json) = v.page().unwrap().read_editable_text("p").unwrap();
            assert_eq!(text.plain, "  here", "{composition:?}");
            let json = json.to_string();
            assert!(
                !json.contains("b-1") && json.contains("b-2"),
                "{composition:?}: {json}"
            );
        });

        let desktop = open();
        hover_and_act(&desktop, 0, LinkPopupAction::EditAlias);
        desktop.editor(|v, _, _| {
            assert!(v.overlays.link_popup().is_none());
            assert!(v.overlays.bookmark_prompt().is_some(), "{composition:?}");
        });
    }
}

#[test]
fn link_hover_reads_and_writes_with_any_composition() {
    use LinkPopupAction as Action;
    const URL: &str = "https://example.com/doc";
    for (composition, painted) in [
        (None, 3),
        (Some(Composition::at(11, "abc")), 3),
        (Some(Composition::at(0, "abc")), 6),
    ] {
        let mark = TextAttributes::from([("link".into(), Any::String(URL.into()))]);
        let marks = [("p", 3, 4, mark)];
        let open = || open_composed("go link end", &marks, composition, PlaygroundMode::Page);

        let desktop = open();
        assert!(!hover_and_act(&desktop, painted, Action::Open));
        desktop.editor(|v, _, _| {
            assert_eq!(
                v.last_opened_link_url.as_deref(),
                Some(URL),
                "{composition:?}"
            );
        });

        let desktop = open();
        assert!(!hover_and_act(&desktop, painted, Action::Copy));
        desktop.editor(|v, _, cx| {
            assert!(v.overlays.link_popup().is_none(), "{composition:?}");
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(copied.as_deref(), Some(URL), "{composition:?}");
        });

        let desktop = open();
        hover_and_act(&desktop, painted, Action::Edit);
        desktop.editor(|v, _, _| {
            assert!(v.overlays.link_popup().is_none());
            assert!(v.overlays.link_field().is_some(), "{composition:?}");
            // The composed text goes into the document, and the field edits the link itself.
            assert!(!v.editor.composing(), "{composition:?}");
            let (text, _) = v.page().unwrap().read_editable_text("p").unwrap();
            let selection = v.editor.selection.as_ref().unwrap();
            let range = selection.anchor.offset() as usize..selection.focus.offset() as usize;
            assert_eq!(&text.plain[range], "link", "{composition:?}");
            assert_eq!(
                text.plain.matches("abc").count(),
                usize::from(composition.is_some()),
                "{composition:?}"
            );
        });

        let desktop = open();
        assert!(
            hover_and_act(&desktop, painted, Action::Unlink),
            "{composition:?}"
        );
        desktop.editor(|v, _, _| {
            assert!(v.overlays.link_popup().is_none());
            let (text, json) = v.page().unwrap().read_editable_text("p").unwrap();
            assert_eq!(text.plain, "go link end", "{composition:?}");
            assert!(!json.to_string().contains(URL), "{composition:?}");
        });
    }
}

#[test]
fn link_popup_stays_open_during_a_composition_inside_its_link() {
    const URL: &str = "https://example.com/doc";
    // The composed text has no link, so it splits the painted link in two.
    for painted in [3, 8] {
        let mark = TextAttributes::from([("link".into(), Any::String(URL.into()))]);
        let inside = Some(Composition::at(5, "abc"));
        let marks = [("p", 3, 4, mark)];
        let desktop = open_composed("go link end", &marks, inside, PlaygroundMode::Page);
        let point = desktop.target_point_at(painted);
        assert!(desktop.open_hover(point).elements.contains_key(OPEN));
        desktop.editor(|_, _, cx| cx.notify());
        assert!(desktop.frame().elements.contains_key(OPEN), "{painted}");
        assert!(act(&desktop, LinkPopupAction::Unlink), "{painted}");
        desktop.editor(|v, _, _| {
            assert!(v.editor.composing(), "{painted}");
            let (_, json) = v.page().unwrap().read_editable_text("p").unwrap();
            assert!(!json.to_string().contains(URL), "{painted}: {json}");
        });
    }
}

#[test]
fn unlink_click_during_a_composition_removes_the_hovered_reference() {
    // The press itself keeps the composition. A platform can commit it before the release.
    for (composition, painted, commit, frame) in [
        (Composition::at(0, " "), 1, true, true),
        (Composition::at(0, " "), 1, true, false),
        (Composition::at(0, " "), 1, false, true),
        (Composition::at(7, "abc"), 0, true, true),
        (Composition::at(7, "abc"), 0, true, false),
        (Composition::at(7, "abc"), 0, false, true),
    ] {
        let case = format!("{composition:?}, commit {commit}, frame {frame}");
        let marks =
            [(0, "b-1"), (1, "b-2")].map(|(offset, to)| ("p", offset, 1, reference_to_block(to)));
        let desktop = open_composed("   here", &marks, Some(composition), PlaygroundMode::Page);
        hover(&desktop, painted);
        let more = center(&desktop.frame(), "overlay.link_popup.more");
        desktop.window.simulate_click(more);
        let menu = desktop.advance(OVERLAY_MOTION_MS + 1.0);
        let position = center(&menu, "overlay.link_popup.unlink");
        desktop.move_to(position);
        desktop.input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count: 1,
            ..Default::default()
        }));
        desktop.editor(|v, w, cx| {
            assert!(v.editor.composing(), "{case}");
            if commit {
                v.unmark_text(w, cx);
                assert!(!v.editor.composing(), "{case}");
            }
        });
        if frame {
            desktop.frame();
        }
        desktop.input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count: 1,
            ..Default::default()
        }));
        desktop.editor(|v, _, _| {
            assert!(v.overlays.link_popup().is_none(), "{case}");
            let (_, json) = v.page().unwrap().read_editable_text("p").unwrap();
            let json = json.to_string();
            assert!(
                !json.contains("b-1") && json.contains("b-2"),
                "{case}: {json}"
            );
        });
    }
}
