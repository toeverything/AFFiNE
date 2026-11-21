//! Text edits whose range comes from the document and not from the last frame.

use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType},
};
use serde_json::json;
use ui::{Context, EntityInputHandler, Pixels, Point, Window, point, px};
use y_octo::{Any, SessionValue};

use super::{DocPoint, DocumentSelection, text_content};
use crate::{
    DocState, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundView,
    block_flow::FlowRect,
    directory::{
        EditorDocId, EditorDocMode, EditorDocPreview, EditorDocSummary, InMemoryDocDirectory,
    },
    tests::{Session, open},
};

const PAGE: PlaygroundMode = PlaygroundMode::Page;
const EDGELESS: PlaygroundMode = PlaygroundMode::Edgeless;

/// One document in one editing surface: `note` in either mode, or the text `et` on the canvas.
struct Doc {
    session: Session,
    container: &'static str,
}

fn para(text: &str) -> BlockSpec {
    BlockSpec::Paragraph {
        paragraph_type: ParagraphType::Text,
        text: text.into(),
    }
}

impl Doc {
    /// `p` "alpha", then the blocks of `middle`, then `q` "omega" and `z` "last".
    fn open(middle: &str, mode: PlaygroundMode, container: &'static str) -> Self {
        let options = PlaygroundOptions {
            hide_chrome: true,
            ..Default::default()
        };
        let session = open(1000, 800, options);
        let mut document = DocState::new("document-range", 95).unwrap();
        document
            .workspace
            .create_page(HOME_PAGE_ID, "Architecture", 1)
            .unwrap();
        let page = document.workspace.page_mut(HOME_PAGE_ID).unwrap();
        let mut add = |id: &str, spec: BlockSpec, parent: Option<&str>| {
            page.add_block(id, spec, parent, None, 2).unwrap();
        };
        let title = "Architecture".into();
        add("page", BlockSpec::Page { title }, None);
        add("surface", BlockSpec::Surface, Some("page"));
        let xywh = Some("[40,60,520,420]".into());
        add("note", BlockSpec::Note { xywh }, Some("page"));
        let xywh = Some("[700,60,520,420]".into());
        add("other", BlockSpec::Note { xywh }, Some("page"));
        add("o", para("other"), Some("other"));
        if container == "et" {
            let xywh = Some("[40,600,300,200]".into());
            add("et", BlockSpec::EdgelessText { xywh }, Some("surface"));
            add("n", para("in note"), Some("note"));
        }
        let parent = Some(container);
        add("p", para("alpha"), parent);
        match middle {
            "nested" => {
                add("m", para("mid"), parent);
                add("k", para("kid"), Some("m"));
            }
            "far" => (0..80).for_each(|i| add(&format!("m{i}"), para("mid"), parent)),
            "table" => add(
                "t",
                BlockSpec::Table {
                    rows: vec![vec!["one".into(), "two".into()]],
                },
                parent,
            ),
            "heading" => add(
                "h",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::H1,
                    text: "head".into(),
                },
                parent,
            ),
            "database" => {
                add(
                    "db",
                    BlockSpec::Database(DatabaseSpec {
                        title: "Tasks".into(),
                        columns: Default::default(),
                        views: vec![DatabaseViewSpec {
                            id: "view".into(),
                            name: "Table".into(),
                            mode: "table".into(),
                            raw: json!({}),
                        }],
                        cells: Default::default(),
                    }),
                    parent,
                );
                add("row", para("row"), Some("db"));
            }
            _ => assert_eq!(middle, ""),
        }
        add("q", para("omega"), parent);
        add("z", para("last"), parent);
        page.stop_capturing().unwrap();
        let mut directory = InMemoryDocDirectory::new();
        directory.upsert_preview(
            EditorDocId::from(HOME_PAGE_ID),
            EditorDocPreview {
                title: "Architecture".into(),
                ..Default::default()
            },
        );
        directory.upsert(EditorDocSummary {
            id: EditorDocId::from(HOME_PAGE_ID),
            title: "Architecture".into(),
            mode: EditorDocMode::Page,
            updated_at_ms: 1,
        });
        let doc = Self { session, container };
        doc.edit(|v, _, cx| {
            v.set_document(document, cx);
            v.set_doc_directory(Box::new(directory));
            if mode == EDGELESS {
                v.set_mode_immediate(mode, cx);
                v.set_edgeless_camera(-100.0, -100.0, 0.8, cx);
            }
        });
        doc.frame();
        if mode == EDGELESS {
            doc.edit(|v, w, cx| assert!(v.edgeless_begin_inline_edit(container, w, cx)));
            doc.frame();
        }
        doc
    }

    fn edit<R>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) -> R,
    ) -> R {
        self.session
            .app
            .update(|cx| self.session.window.update(cx, f).unwrap())
    }

    fn frame(&self) {
        self.session.frame();
    }

    fn select(&self, from: (&str, u64), to: (&str, u64)) {
        self.edit(|v, w, cx| select(v, from, to, w, cx));
    }

    fn mark(&self, text: &str) {
        self.edit(|v, w, cx| v.replace_and_mark_text_in_range(None, text, None, w, cx));
    }

    /// An edit of a peer, which reaches the view as `PlaygroundView::handle_room_event` does.
    fn peer(&self, f: impl FnOnce(&mut blocksuite_playground_doc::session::PageDocSession)) {
        self.edit(|v, _, cx| {
            f(v.state.workspace.page_mut(HOME_PAGE_ID).unwrap());
            v.apply_remote_doc_changed(cx);
            cx.notify();
        });
        self.frame();
    }

    /// The text of each block of the surface, after the title when an edit changed it. The
    /// directory must list the title that the document has.
    fn text(&self) -> String {
        self.edit(|v, _, _| text(v, self.container))
    }

    fn act(&self, act: &str) {
        self.edit(|v, w, cx| match act {
            "type" => v.replace_text_in_range(None, "X", w, cx),
            "unmark" => v.unmark_text(w, cx),
            "click" => select(v, ("z", 0), ("z", 0), w, cx),
            "blur" => v.commit_active_preedit(w, cx),
            "cancel" => v.replace_and_mark_text_in_range(None, "", None, w, cx),
            "paste" => v.paste(ui::ClipboardItem::new_string("X".into()), w, cx),
            "paste-lines" => v.paste(ui::ClipboardItem::new_string("X\n\nY".into()), w, cx),
            "copy" => assert!(v.clipboard_slice().is_some()),
            _ => v.editor_key_down(&key(act), w, cx),
        });
    }

    fn undo(&self) {
        self.edit(|v, w, cx| v.history(false, w, cx).unwrap());
    }

    /// The window position of the middle of the first line of `id`.
    fn point_of(&self, id: &str) -> Point<Pixels> {
        self.edit(|v, w, _| {
            let (_, layout, transform) = v.active_overlay_target().unwrap();
            let block = layout.block(id).unwrap();
            let (x, y) = (block.x + 8.0, block.y + 12.0);
            if let Some(transform) = transform {
                let screen = transform.rect_to_screen(&FlowRect::new(x, y, 0.0, 0.0));
                return point(px(screen.x), px(screen.y));
            }
            let (origin, size) = v.canvas_rect(w);
            let geometry = v.current_page_geometry(size.width.into());
            origin + point(px(geometry.column_x + x), px(y - v.scroll_offset()))
        })
    }
}

fn select(
    v: &mut PlaygroundView,
    from: (&str, u64),
    to: (&str, u64),
    w: &mut Window,
    cx: &mut Context<PlaygroundView>,
) {
    let selection = DocumentSelection {
        anchor: DocPoint::new(from.0, from.1),
        focus: DocPoint::new(to.0, to.1),
    };
    v.change_selection(selection, w, cx);
}

fn key(key: &str) -> ui::KeyDownEvent {
    ui::KeyDownEvent {
        keystroke: ui::Keystroke {
            modifiers: ui::Modifiers::default(),
            key: key.into(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    }
}

fn text(v: &PlaygroundView, container: &str) -> String {
    let snapshot = v.page_snapshot().unwrap();
    let title = text_content(snapshot.root.as_ref().unwrap()).unwrap();
    let listed = v
        .doc_directory()
        .doc_preview(&EditorDocId::from(HOME_PAGE_ID))
        .unwrap()
        .title;
    assert_eq!(
        listed, title,
        "the directory lists the title of the document"
    );
    let mut out = Vec::new();
    if title != "Architecture" {
        out.push(format!("# {title}"));
    }
    let blocks = snapshot.block(container).unwrap();
    for node in blocks.children.iter().flat_map(|node| node.walk()) {
        match &node.content {
            BlockContent::Table(table) => out.extend(table.rows.iter().flat_map(|row| {
                table.columns.iter().map(|column| {
                    let cell = table.cell(&row.row_id, &column.column_id);
                    format!("<{}>", cell.map_or("", |cell| cell.text.plain.as_str()))
                })
            })),
            BlockContent::Database(_) => out.push("db".into()),
            _ => out.push(text_content(node).unwrap_or_default().into()),
        }
    }
    out.join("|")
}

const SURFACES: [(PlaygroundMode, &str); 3] =
    [(PAGE, "note"), (EDGELESS, "note"), (EDGELESS, "et")];

/// What each edit leaves of a range with `head` before it and `tail` after it.
const EDITS: [(&str, bool, &str); 12] = [
    ("type", true, "{head}X{tail}"),
    ("unmark", true, "{head}n{tail}"),
    ("click", true, "{head}n{tail}"),
    ("blur", true, "{head}n{tail}"),
    ("cancel", true, "{all}"),
    ("type", false, "{head}X{tail}"),
    ("backspace", false, "{head}{tail}"),
    ("delete", false, "{head}{tail}"),
    ("enter", false, "{head}|{tail}"),
    ("paste", false, "{head}X{tail}"),
    ("paste-lines", false, "{head}X||Y{tail}"),
    ("copy", false, "{all}"),
];

#[test]
fn edits_of_a_range_across_blocks_write_the_same_text_on_each_surface() {
    for (mode, container) in SURFACES {
        for (middle, title, backward) in [
            ("", false, false),
            ("", false, true),
            ("nested", false, false),
            ("far", false, false),
            ("table", false, false),
            ("", true, false),
            ("", true, true),
        ] {
            if title && container == "et" {
                continue;
            }
            // Each edit starts from the text that the undo of the edit before it restored.
            let doc = Doc::open(middle, mode, container);
            let all = doc.text();
            for (act, composed, want) in EDITS {
                let name =
                    format!("{mode:?} {container} {middle} {title} {backward} {act} {composed}");
                let start = if title { ("page", 4) } else { ("p", 2) };
                let (from, to) = if backward {
                    (("q", 2), start)
                } else {
                    (start, ("q", 2))
                };
                doc.select(from, to);
                doc.frame();
                if composed {
                    for text in ["k", "n"] {
                        doc.mark(text);
                        doc.frame();
                    }
                }
                doc.act(act);
                let want = if want == "{all}" {
                    all.clone()
                } else {
                    let head = if title { "# Arch" } else { "al" };
                    want.replace("{head}", head).replace("{tail}", "ega") + "|last"
                };
                assert_eq!(doc.text(), want, "{name}");
                doc.frame();
                assert_eq!(doc.text(), want, "{name}, after a frame");
                doc.edit(|v, _, _| assert!(!v.editor.composing(), "{name}"));
                if want != all {
                    doc.undo();
                    assert_eq!(doc.text(), all, "{name}, undone");
                }
            }
        }
    }
}

#[test]
fn a_composition_in_the_title_lists_the_title_that_the_document_has() {
    for mode in [PAGE, EDGELESS] {
        for (act, want) in [
            ("type", "X"),
            ("unmark", "n"),
            ("click", "n"),
            ("blur", "n"),
        ] {
            let doc = Doc::open("", mode, "note");
            doc.select(("page", 4), ("page", 4));
            doc.mark("n");
            doc.frame();
            doc.act(act);
            let want = format!("# Arch{want}itecture|alpha|omega|last");
            assert_eq!(doc.text(), want, "{mode:?} {act}");
        }
    }
}

#[test]
fn an_edit_right_after_enter_does_not_wait_for_a_frame() {
    for (mode, container) in SURFACES {
        for (act, want) in [
            ("type", "aXha|omega|last"),
            ("backspace", "aha|omega|last"),
            ("enter", "a|ha|omega|last"),
            ("paste-lines", "aX||Yha|omega|last"),
            ("compose", "aXha|omega|last"),
            ("slash", "al| /pha|omega|last"),
        ] {
            let doc = Doc::open("", mode, container);
            doc.select(("p", 2), ("p", 2));
            // One update holds both edits, so no frame comes between them.
            doc.edit(|v, w, cx| {
                v.editor_key_down(&key("enter"), w, cx);
                let new = v.editor.selection.as_ref().unwrap().focus.block_id.clone();
                if act == "slash" {
                    v.replace_text_in_range(None, " /", w, cx);
                    assert!(v.editor.slash_trigger.is_some(), "{mode:?} {container}");
                    return;
                }
                select(v, ("p", 1), (&new, 1), w, cx);
                match act {
                    "compose" => {
                        v.replace_and_mark_text_in_range(None, "n", None, w, cx);
                        v.replace_text_in_range(None, "X", w, cx);
                    }
                    "type" => v.replace_text_in_range(None, "X", w, cx),
                    "paste-lines" => {
                        v.paste(ui::ClipboardItem::new_string("X\n\nY".into()), w, cx);
                    }
                    _ => v.editor_key_down(&key(act), w, cx),
                }
            });
            assert_eq!(doc.text(), want, "{mode:?} {container} {act}");
        }
    }
}

#[test]
fn a_range_with_a_folded_end_is_written_and_one_undo_restores_text_and_fold() {
    for (mode, container) in SURFACES {
        for (act, composed, want) in EDITS {
            if matches!(act, "cancel" | "copy" | "click") {
                continue;
            }
            let doc = Doc::open("heading", mode, container);
            let folded = |doc: &Doc| {
                doc.edit(|v, _, _| {
                    let heading = v.page_snapshot().unwrap().block("h").unwrap();
                    matches!(&heading.content, BlockContent::Paragraph { collapsed, .. } if *collapsed)
                })
            };
            doc.select(("p", 2), ("q", 2));
            doc.frame();
            doc.peer(|page| {
                page.set_block_prop("h", "prop:collapsed", SessionValue::Any(Any::True), 5)
                    .unwrap();
                page.stop_capturing().unwrap();
            });
            assert!(folded(&doc));
            let all = doc.text();
            if composed {
                doc.mark("n");
                doc.frame();
            }
            doc.act(act);
            let name = format!("{mode:?} {container} {act} {composed}");
            let want = want.replace("{head}", "al").replace("{tail}", "ega") + "|last";
            assert_eq!(doc.text(), want, "{name}");
            doc.undo();
            assert_eq!(doc.text(), all, "{name}, undone");
            assert!(folded(&doc), "{name}");
        }
    }
}

#[test]
fn a_composition_moves_to_the_end_that_a_peer_left() {
    for (mode, container) in SURFACES {
        for (gone, backward, want) in [
            ("q", false, "alnpha|last"),
            ("p", false, "omnega|last"),
            ("q", true, "alnpha|last"),
            ("both", false, "last"),
        ] {
            for act in ["unmark", "click", "blur"] {
                let name = format!("{mode:?} {container} {gone} {backward} {act}");
                let doc = Doc::open("", mode, container);
                if backward {
                    doc.select(("q", 2), ("p", 2));
                } else {
                    doc.select(("p", 2), ("q", 2));
                }
                doc.mark("n");
                doc.frame();
                doc.peer(|page| {
                    for id in ["p", "q"]
                        .into_iter()
                        .filter(|id| gone == *id || gone == "both")
                    {
                        page.delete_block_subtree(container, id, 6).unwrap();
                    }
                });
                doc.edit(|v, _, _| assert_eq!(v.editor.composing(), gone != "both", "{name}"));
                doc.act(act);
                assert_eq!(doc.text(), want, "{name}");
            }
        }
    }
}

#[test]
fn a_composition_stays_at_its_start_when_a_peer_moves_the_end_out_of_the_note() {
    for mode in [PAGE, EDGELESS] {
        for (to, want) in [("other", "alnpha|last"), ("db", "alnpha|db|row|omega|last")] {
            // Page mode shows both notes, so there a range into the other one stays valid.
            if mode == PAGE && to == "other" {
                continue;
            }
            let doc = Doc::open(if to == "db" { "database" } else { "" }, mode, "note");
            doc.select(("p", 2), ("q", 2));
            doc.mark("n");
            doc.frame();
            doc.peer(|page| {
                page.reparent_block("q", "note", to, 1, 6).unwrap();
            });
            doc.act("unmark");
            assert_eq!(doc.text(), want, "{mode:?} {to}");
        }
    }
}

#[test]
fn a_range_that_leaves_the_edited_text_is_refused() {
    for (mode, middle, from, to) in [
        (PAGE, "database", ("p", 2), ("row", 1)),
        (PAGE, "database", ("row", 1), ("q", 2)),
        (EDGELESS, "database", ("p", 2), ("row", 1)),
        (EDGELESS, "", ("p", 2), ("o", 2)),
        (EDGELESS, "", ("o", 1), ("o", 2)),
        (PAGE, "", ("p", 2), ("gone", 0)),
        (EDGELESS, "", ("gone", 0), ("gone", 0)),
        (PAGE, "database", ("page", 4), ("row", 1)),
        (EDGELESS, "database", ("page", 4), ("row", 1)),
    ] {
        for text in ["X", ""] {
            let doc = Doc::open(middle, mode, "note");
            let all = doc.text();
            let selection = DocumentSelection {
                anchor: DocPoint::new(from.0, from.1),
                focus: DocPoint::new(to.0, to.1),
            };
            let done = doc.edit(|v, w, cx| v.replace_selection(selection, text, w, cx));
            assert!(done.is_err(), "{mode:?} {from:?} {to:?} {text}");
            assert_eq!(doc.text(), all, "{mode:?} {from:?} {to:?} {text}");
        }
    }
}

/// The document refuses this edit after the range is checked: the children of the removed
/// block need a Page-visible note, and this one is hidden.
#[test]
fn a_title_edit_that_the_document_refuses_keeps_the_listed_title() {
    for act in ["type", "backspace", "paste"] {
        let doc = Doc::open("nested", EDGELESS, "note");
        doc.peer(|page| {
            for note in ["note", "other"] {
                page.set_block_prop(note, "prop:hidden", SessionValue::Any(Any::True), 5)
                    .unwrap();
            }
        });
        let all = doc.text();
        doc.select(("page", 4), ("m", 1));
        doc.act(act);
        assert_eq!(doc.text(), all, "{act}");
    }
}

#[test]
fn a_database_row_title_takes_text_without_typed_menus_and_is_laid_out_again() {
    for mode in [PAGE, EDGELESS] {
        for (text, end, want) in [
            ("X", 3, "rX"),
            ("(", 3, "r("),
            ("X", 1, "rXow"),
            ("/", 1, "r/ow"),
            ("@", 1, "r@ow"),
            ("[[", 1, "r[[ow"),
        ] {
            let name = format!("{mode:?} {text} {end}");
            let doc = Doc::open("database", mode, "note");
            let body = || {
                doc.edit(|v, _, _| {
                    let (_, layout, _) = v.active_overlay_target().unwrap();
                    layout.block("db").unwrap().body.clone()
                })
            };
            doc.select(("row", 1), ("row", end));
            doc.frame();
            let before = body();
            doc.edit(|v, w, cx| {
                v.replace_text_in_range(None, text, w, cx);
                let (slash, linked) = (&v.editor.slash_trigger, &v.editor.linked_doc_trigger);
                assert!(slash.is_none() && linked.is_none(), "{name}");
            });
            assert_eq!(doc.text(), format!("alpha|db|{want}|omega|last"), "{name}");
            doc.frame();
            assert!(!std::rc::Rc::ptr_eq(&before, &body()), "{name}");
        }
    }
}

#[test]
fn a_click_outside_a_composed_table_cell_keeps_the_text() {
    for mode in [PAGE, EDGELESS] {
        let doc = Doc::open("table", mode, "note");
        doc.edit(|v, w, cx| {
            let snapshot = v.page_snapshot().unwrap();
            let BlockContent::Table(table) = &snapshot.block("t").unwrap().content else {
                panic!("a table");
            };
            let row = table.rows[0].row_id.clone();
            let column = table.columns[0].column_id.clone();
            v.focus_table_cell("t".into(), row, column, None, w, cx);
        });
        doc.frame();
        doc.mark("n");
        doc.frame();
        let at = doc.point_of("z");
        doc.session.headless.simulate_click(at);
        doc.frame();
        doc.edit(|v, _, _| {
            let selection = v
                .editor
                .selection
                .as_ref()
                .map(|sel| sel.focus.block_id.as_str());
            assert_eq!(selection, Some("z"), "{mode:?}");
        });
        assert_eq!(doc.text(), "alpha|<onen>|<two>|omega|last", "{mode:?}");
    }
}

#[test]
fn remote_shorten_before_composition_keeps_preedit_and_moves_caret() {
    use blocksuite_playground_doc::session::PageDocSession;

    let doc = Doc::open("", PAGE, "note");
    doc.select(("p", 5), ("p", 5));
    doc.mark("n");
    doc.frame();
    doc.edit(|v, _, cx| {
        let update = v
            .state
            .workspace
            .page(HOME_PAGE_ID)
            .unwrap()
            .encode_update_v1()
            .unwrap();
        let mut peer = PageDocSession::new(HOME_PAGE_ID, 4242).unwrap();
        peer.apply_remote_update_v1(&update).unwrap();
        let sv = peer.encode_state_vector_v1().unwrap();
        peer.apply_text_delta(
            "p",
            "prop:text",
            &[y_octo::TextDeltaOp::Delete { delete: 2 }],
            10,
        )
        .unwrap();
        let diff = peer.encode_diff_v1(&sv).unwrap();
        v.state
            .workspace
            .page_mut(HOME_PAGE_ID)
            .unwrap()
            .apply_remote_update_v1(&diff)
            .unwrap();
        v.apply_remote_doc_changed(cx);
        assert_eq!(
            v.editor.preedit.as_ref().map(|pre| pre.text.as_str()),
            Some("n")
        );
        assert_eq!(v.editor.selection.as_ref().unwrap().focus.offset(), 3);
    });
}

#[test]
fn backspace_at_new_block_start_right_after_enter_uses_fresh_layout() {
    for (mode, container) in SURFACES {
        let doc = Doc::open("", mode, container);
        doc.select(("p", 2), ("p", 2));
        doc.edit(|v, w, cx| {
            v.editor_key_down(&key("enter"), w, cx);
            v.editor_key_down(&key("backspace"), w, cx);
        });
        assert_eq!(doc.text(), "alpha|omega|last", "{mode:?} {container}");
    }
}

#[test]
fn edit_document_remote_delete_clears_or_rescues_composition() {
    let doc = Doc::open("", PAGE, "note");
    doc.select(("p", 2), ("p", 2));
    doc.mark("n");
    doc.frame();
    doc.edit(|v, _, cx| {
        v.edit_document(cx, |state| {
            state
                .workspace
                .page_mut(HOME_PAGE_ID)
                .unwrap()
                .delete_block_subtree("note", "p", 10)
                .unwrap();
        });
        assert!(
            v.editor.selection.is_none(),
            "selection stayed dangling after edit_document deleted composed block"
        );
        assert!(
            v.editor.preedit.is_none(),
            "preedit stayed dangling after edit_document deleted composed block"
        );
    });
    doc.select(("q", 0), ("q", 0));
    doc.act("type");
    assert_eq!(doc.text(), "Xomega|last");

    let cross = Doc::open("", PAGE, "note");
    cross.select(("p", 2), ("q", 2));
    cross.mark("n");
    cross.frame();
    cross.edit(|v, _, cx| {
        v.edit_document(cx, |state| {
            state
                .workspace
                .page_mut(HOME_PAGE_ID)
                .unwrap()
                .delete_block_subtree("note", "q", 10)
                .unwrap();
        });
        assert_eq!(
            v.editor
                .selection
                .as_ref()
                .map(|sel| sel.focus.block_id.as_str()),
            Some("p")
        );
        assert_eq!(
            v.editor.preedit.as_ref().map(|pre| pre.text.as_str()),
            Some("n")
        );
    });
}

#[test]
fn title_rename_rejection_aborts_paste_and_backspace_merge() {
    use crate::directory::{DirectoryError, DocQueryPage, DocQueryRequest, WorkspaceDocDirectory};

    struct RejectRenameDir;
    impl WorkspaceDocDirectory for RejectRenameDir {
        fn doc_preview(&self, id: &EditorDocId) -> Option<EditorDocPreview> {
            (id.as_str() == HOME_PAGE_ID).then(|| EditorDocPreview {
                title: "Architecture".into(),
                ..Default::default()
            })
        }
        fn query_linked_docs(&self, _: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
            Ok(DocQueryPage::default())
        }
        fn rename_doc_title(
            &mut self,
            _: &EditorDocId,
            _: &str,
        ) -> Result<EditorDocSummary, DirectoryError> {
            Err(DirectoryError::Other("title rejected".into()))
        }
        fn create_linked_doc(
            &mut self,
            _: &str,
            _: EditorDocMode,
            _: Option<&str>,
        ) -> Result<EditorDocSummary, DirectoryError> {
            Err(DirectoryError::Other("creation disabled".into()))
        }
        fn has_create_intent(&self, _: &str) -> bool {
            false
        }
        fn is_create_intent_linked(&self, _: &str) -> bool {
            false
        }
        fn mark_create_intent_linked(&mut self, _: &str) {}
        fn mark_doc_root_registered(&mut self, _: &EditorDocId) {}
    }

    for act in ["paste", "backspace-merge"] {
        let doc = Doc::open("", PAGE, "note");
        doc.edit(|v, _, _| {
            v.custom_doc_directory = Some(Box::new(RejectRenameDir));
        });
        match act {
            "paste" => {
                doc.select(("page", 0), ("page", 0));
                doc.edit(|v, w, cx| {
                    v.paste(ui::ClipboardItem::new_string("X".into()), w, cx);
                    assert!(v.preflight_renamed_title.is_none(), "{act}");
                });
            }
            "backspace-merge" => {
                doc.select(("p", 0), ("p", 0));
                doc.edit(|v, w, cx| {
                    v.editor_key_down(&key("backspace"), w, cx);
                    assert!(v.preflight_renamed_title.is_none(), "{act}");
                });
            }
            _ => unreachable!(),
        }
        assert_eq!(doc.text(), "alpha|omega|last", "{act}");
    }
}
