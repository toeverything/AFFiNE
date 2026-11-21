use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

use ui::{EntityInputHandler, Keystroke};

use crate::{
    HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme,
    tests::{Session, open},
};

use super::tests::{find_shortcut, fixture, open_replace_shortcut, set_query, set_replacement};

fn load_words(session: &Session, text: &str) {
    let mut doc = fixture(0);
    doc.workspace
        .ensure_page(HOME_PAGE_ID)
        .unwrap()
        .add_block(
            "words",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: text.into(),
            },
            Some("note"),
            Some(0),
            10,
        )
        .unwrap();
    session.view(|view, cx| view.set_document(doc, cx));
    session.frame();
}

fn click(session: &Session, action: &str) {
    let (shot, _) = session.frame();
    let bounds = shot.elements[&format!("overlay.page_find.{action}")].bounds;
    session.headless.simulate_click(ui::point(
        ui::px(bounds.x + bounds.width / 2.0),
        ui::px(bounds.y + bounds.height / 2.0),
    ));
}

#[test]
fn page_find_whole_word_filters_highlights_navigation_and_replacements() {
    let session = open(800, 600, PlaygroundOptions::default());
    load_words(&session, "catapult 🐈 cat, écat CAT cat_2 cat.");
    open_replace_shortcut(&session);
    set_replacement(&session, "dog");
    set_query(&session, "cat");

    let assert_matches = |current: usize, total: usize| {
        let (shot, _) = session.frame();
        let count = format!("{current} / {total}");
        assert_eq!(
            shot.elements["overlay.page_find.count"].text.as_deref(),
            Some(count.as_str())
        );
        assert_eq!(
            shot.elements
                .keys()
                .filter(|id| id.starts_with("page.find."))
                .count(),
            total
        );
        assert!(
            shot.elements
                .contains_key(&format!("page.find.current.{}.0", current - 1))
        );
    };
    let text = || {
        session.view(|view, _| {
            view.page()
                .unwrap()
                .read_editable_text("words")
                .unwrap()
                .0
                .plain
        })
    };

    assert_matches(1, 6);
    click(&session, "whole_word");
    assert_matches(1, 3);
    click(&session, "previous");
    assert_matches(3, 3);
    click(&session, "next");
    assert_matches(1, 3);
    click(&session, "previous");
    click(&session, "replace");
    assert_eq!(text(), "catapult 🐈 cat, écat CAT cat_2 dog.");
    assert_matches(1, 2);
    click(&session, "replace_all");
    assert_eq!(text(), "catapult 🐈 dog, écat dog cat_2 dog.");

    let (shot, _) = session.frame();
    assert_eq!(
        shot.elements["overlay.page_find.count"].text.as_deref(),
        Some("No matches")
    );
    assert!(!shot.elements.keys().any(|id| id.starts_with("page.find.")));
    click(&session, "whole_word");
    assert_matches(1, 3);
}

#[test]
fn page_replace_all_tests_overlapping_starts_after_a_rejected_whole_word_candidate() {
    let session = open(800, 600, PlaygroundOptions::default());
    load_words(&session, "xcat cat cat");
    open_replace_shortcut(&session);
    set_query(&session, "cat cat");
    set_replacement(&session, "dog");
    click(&session, "whole_word");

    let shot = session.frame().0;
    assert_eq!(
        shot.elements["overlay.page_find.count"].text.as_deref(),
        Some("1 / 1")
    );
    click(&session, "replace_all");
    session.view(|view, _| {
        let actual = view
            .page()
            .unwrap()
            .read_editable_text("words")
            .unwrap()
            .0
            .plain;
        assert_eq!(actual, "xcat dog");
    });
}

#[test]
fn narrow_page_find_keeps_a_visible_caret_when_typing_without_matches() {
    let session = open(
        320,
        480,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        },
    );
    find_shortcut(&session);
    let query = "qzqqzqqzqqzq";
    set_query(&session, query);
    let (shot, _) = session.frame();
    let input = &shot.elements["overlay.page_find.query"];
    assert_eq!(
        shot.elements["overlay.page_find.count"].text.as_deref(),
        Some("No matches")
    );
    assert!(input.bounds.width >= 32.0);
    let focused = session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| view.page_find_has_focus(window, cx))
            .unwrap()
    });
    assert!(focused);

    let handled = session.app.update(|cx| {
        ui::AnyWindowHandle::from(session.window)
            .update(cx, |_, window, cx| {
                window.dispatch_keystroke(
                    Keystroke {
                        key: "x".into(),
                        key_char: Some("x".into()),
                        modifiers: Default::default(),
                    },
                    cx,
                )
            })
            .unwrap()
    });
    assert!(handled);
    let (shot, image) = session.frame();
    let input = &shot.elements["overlay.page_find.query"];
    let typed = format!("{query}x");
    assert_eq!(input.text.as_deref(), Some(typed.as_str()));
    let caret = session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                let field = view.page_find.as_ref().unwrap().input.clone();
                field.update(cx, |field, cx| {
                    field
                        .bounds_for_range(typed.len()..typed.len(), Default::default(), window, cx)
                        .unwrap()
                })
            })
            .unwrap()
    });
    let x = f32::from(caret.origin.x);
    let y = f32::from(caret.origin.y) as u32;
    assert!(x >= input.bounds.x && x + 1.0 <= input.bounds.right());
    let ink = (y..y + 18)
        .filter(|&y| image.get_pixel(x.round() as u32, y)[0] < 90)
        .count();
    assert!(ink >= 14, "caret column has {ink} ink pixels");
}
