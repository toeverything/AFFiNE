use std::rc::Rc;

use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot, TextAlign as BlockAlign},
    schema::{BlockSpec, ParagraphType},
};
use ui::Direction;
use y_octo::{Any, TextDeltaOp, TextInsert};

use super::tests::with_view;
use crate::{
    DocState, PlaygroundView,
    block_flow::FlowLayout,
    editor_session::{DocPoint, DocumentSelection},
};

const PAGE: &str = "format-writes";
const URL: &str = "https://example.com";

/// `p1` has the child `c1`, `p2` follows them, and `empty` has no text.
fn document() -> DocState {
    let mut doc = DocState::new(PAGE, 93).expect("doc");
    doc.workspace.create_page(PAGE, "Format", 1).expect("page");
    let page = doc.workspace.page_mut(PAGE).expect("page");
    let title = "Format".into();
    page.add_block("root", BlockSpec::Page { title }, None, None, 1)
        .expect("root");
    let note = BlockSpec::Note { xywh: None };
    page.add_block("note", note, Some("root"), None, 1)
        .expect("note");
    for (id, text, parent) in [
        ("p1", "First text", "note"),
        ("c1", "Child text", "p1"),
        ("p2", "Second text", "note"),
        ("empty", "", "note"),
    ] {
        let spec = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        };
        page.add_block(id, spec, Some(parent), None, 1)
            .expect("paragraph");
    }
    doc
}

enum Target {
    Text(&'static str, u64, &'static str, u64),
    Blocks(&'static [&'static str]),
}

#[derive(Clone, Copy)]
enum Write {
    Bold,
    Color,
    Align,
    Link,
    AlignAndLink,
}

/// The plain texts of block `id` that carry `key`.
fn marked(snapshot: &PageSnapshot, id: &str, key: &str) -> Vec<String> {
    let block = snapshot.block(id).expect("block");
    let BlockContent::Paragraph { text, .. } = &block.content else {
        panic!("{id} is not a paragraph");
    };
    text.delta
        .iter()
        .filter_map(|op| match op {
            TextDeltaOp::Insert {
                insert: TextInsert::Text(text),
                format: Some(format),
            } if format.get(key).is_some_and(|value| *value != Any::Null) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn format_writes_skip_the_validation_copy_and_refresh_layout_undo_and_redo() {
    use Target::{Blocks, Text};
    use Write::{Align, AlignAndLink, Bold, Color, Link};

    type Marked = &'static [(&'static str, &'static str)];
    let cases: [(Target, Write, Marked, &[&str]); 13] = [
        (Text("p1", 0, "p1", 5), Bold, &[("p1", "First")], &[]),
        (
            Text("p1", 6, "p2", 6),
            Bold,
            &[("p1", "text"), ("c1", "Child text"), ("p2", "Second")],
            &[],
        ),
        (Text("p2", 7, "empty", 0), Bold, &[("p2", "text")], &[]),
        (Blocks(&["p2"]), Bold, &[("p2", "Second text")], &[]),
        (
            Blocks(&["p1", "p2"]),
            Bold,
            &[
                ("p1", "First text"),
                ("c1", "Child text"),
                ("p2", "Second text"),
            ],
            &[],
        ),
        (Text("p1", 0, "p1", 5), Color, &[("p1", "First")], &[]),
        (Text("p2", 0, "p2", 6), Align, &[], &["p2"]),
        (Text("p1", 0, "p1", 5), Align, &[], &["p1", "c1"]),
        (
            Text("c1", 0, "empty", 0),
            Align,
            &[],
            &["c1", "p2", "empty"],
        ),
        (Blocks(&["p1"]), Align, &[], &["p1", "c1"]),
        (Blocks(&["p2", "empty"]), Align, &[], &["p2", "empty"]),
        (Text("p1", 0, "p1", 5), Link, &[("p1", "First")], &[]),
        (
            Text("p1", 6, "p2", 6),
            AlignAndLink,
            &[("p1", "text"), ("c1", "Child text"), ("p2", "Second")],
            &["p1", "c1", "p2"],
        ),
    ];
    for (case, (target, write, marks, centered)) in cases.into_iter().enumerate() {
        with_view(Direction::Ltr, |app, window, headless| {
            let update = |f: &mut dyn FnMut(
                &mut PlaygroundView,
                &mut ui::Window,
                &mut ui::Context<PlaygroundView>,
            )| {
                app.update(|cx| window.update(cx, |view, w, cx| f(view, w, cx)))
                    .expect("window");
                headless.request_frame();
            };
            let mut doc = Some(document());
            update(&mut |view, w, cx| {
                view.set_document(doc.take().expect("one document"), cx);
                match target {
                    Text(anchor, from, focus, to) => view.change_selection(
                        DocumentSelection {
                            anchor: DocPoint::new(anchor, from),
                            focus: DocPoint::new(focus, to),
                        },
                        w,
                        cx,
                    ),
                    Blocks(ids) => {
                        let ids = ids.iter().map(|id| (*id).to_owned()).collect();
                        view.set_block_selection(ids, false, w, cx);
                    }
                }
            });

            let key = match write {
                Bold => "bold",
                Color => "color",
                Align | Link | AlignAndLink => "link",
            };
            let check = |written: bool| {
                update(&mut |view, _, _| {
                    let snapshot = view.page_snapshot().expect("snapshot");
                    let layout: Rc<FlowLayout> = view.flow_layout().expect("layout");
                    for id in ["p1", "c1", "p2", "empty"] {
                        let expected: Vec<_> = marks
                            .iter()
                            .filter(|(block, _)| written && *block == id)
                            .map(|(_, text)| (*text).to_owned())
                            .collect();
                        assert_eq!(marked(snapshot, id, key), expected, "case {case}, {id}");
                        let align = if written && centered.contains(&id) {
                            BlockAlign::Center
                        } else {
                            BlockAlign::Left
                        };
                        let block = layout.block(id).expect("laid out");
                        assert_eq!(block.args.align, align, "case {case}, {id}");
                    }
                });
            };
            check(false);

            let body = |id: &str| {
                let mut body = None;
                update(&mut |view, _, _| {
                    let layout = view.flow_layout().expect("layout");
                    body = layout.block(id).map(|block| Rc::clone(&block.body));
                });
                body.expect("body")
            };
            let bodies: Vec<_> = marks.iter().map(|(id, _)| (*id, body(id))).collect();
            update(&mut |view, w, cx| {
                let commits = view.page().expect("page").local_commits();
                let align = Some(BlockAlign::Center);
                let link = Some((Some(URL.to_owned()), None));
                match write {
                    Bold => view.format_mark("bold", w, cx),
                    Color => view.format_color_mark("color", Some("red"), w, cx),
                    Align => view
                        .align_editor_selection(BlockAlign::Center, w, cx)
                        .map(drop),
                    Link => view.format_selection(None, link, w, cx),
                    AlignAndLink => view.format_selection(align, link, w, cx),
                }
                .expect("write");
                let page = view.page().expect("page");
                assert_eq!(page.local_commits(), commits + 1, "case {case}");
                assert!(!page.has_validation_shadow(), "case {case}");
            });
            check(true);
            for (id, old) in &bodies {
                assert!(!Rc::ptr_eq(old, &body(id)), "case {case}, {id}");
            }
            for redo in [false, true] {
                update(&mut |view, w, cx| view.history(redo, w, cx).expect("history"));
                check(redo);
            }
        });
    }
}
