//! A composition in one leaf block shows through `TextPreedit` on the incremental Page pass.
//! Each scenario runs twice: once with a frame after every step, and once laid out cold from
//! the patched page copy after the last step. Both must give the same pixels-relevant state.

mod cross_block;
mod ranges;
mod reparent_order;

use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
};

use blocksuite_editor::database::ActiveCellEditor;
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ListType,
        ParagraphType,
    },
    session::PageDocSession,
};
use serde_json::json;
use ui::{
    AppContext as _, Application, Bounds, Context, EntityInputHandler as _, HeadlessPlatform,
    KeyDownEvent, Keystroke, Modifiers, PlatformInput, Window, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use y_octo::{Any, TextDeltaOp, TextInsert};

use super::preedit_display::is_range_preedit_text_endpoint;
use crate::{
    DocState, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundView,
    editor_session::{DocPoint, DocumentSelection, ShownPreedit},
    theme::register_bundled_fonts,
};

thread_local! {
    /// Copies of the whole page made to show a composition, in the page or in a cell.
    pub(super) static PAGE_SNAPSHOT_CLONES: Cell<usize> = const { Cell::new(0) };
}

struct Headless {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    window: WindowHandle<PlaygroundView>,
    headless: ui::HeadlessWindow,
}

impl Headless {
    fn open(doc: DocState) -> Self {
        let platform = HeadlessPlatform::new(960, 640, 1.0);
        let handle: Rc<RefCell<Option<WindowHandle<PlaygroundView>>>> = Rc::default();
        let handle_out = handle.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_bundled_fonts(cx).expect("fonts");
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|cx| PlaygroundView::with_options(PlaygroundOptions::default(), cx))
                    },
                )
                .expect("open window");
            *handle_out.borrow_mut() = Some(window);
        });
        let window = handle.borrow_mut().take().expect("window");
        let headless = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        let view = Self {
            platform,
            app,
            window,
            headless,
        };
        view.run(|view, _, cx| view.set_document(doc, cx));
        view.headless.request_frame();
        view
    }

    fn run<R>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) -> R,
    ) -> R {
        let mut out = None;
        self.app.update(|cx| {
            self.window
                .update(cx, |view, w, cx| out = Some(f(view, w, cx)))
                .expect("view")
        });
        out.expect("result")
    }

    fn frame(&self) {
        self.headless.request_frame();
    }

    fn input(&self, input: PlatformInput) {
        self.frame();
        self.platform.run_until_parked();
        self.headless.dispatch_input(input);
        self.platform.run_until_parked();
    }
}

fn paragraph(text: &str) -> BlockSpec {
    BlockSpec::Paragraph {
        paragraph_type: ParagraphType::Text,
        text: text.into(),
    }
}

/// Leaf paragraphs (plain, wrapped, bidirectional with an embed, bold, empty), a numbered list
/// leaf under a parent, a code block, and `filler` plain paragraphs after them.
fn kinds_doc(filler: usize) -> DocState {
    let mut doc = DocState::new("preedit-block", 61).expect("doc");
    doc.workspace
        .create_page(HOME_PAGE_ID, "Preedit block", 0)
        .expect("page");
    let page = doc.workspace.page_mut(HOME_PAGE_ID).expect("page");
    let mut add = |id: &str, spec: BlockSpec, parent: Option<&str>| {
        page.add_block(id, spec, parent, None, 0).expect("block");
    };
    let list = |kind: ListType, text: &str| BlockSpec::List {
        list_type: kind,
        text: text.into(),
        checked: false,
        order: None,
    };
    add(
        "root",
        BlockSpec::Page {
            title: "Preedit block".into(),
        },
        None,
    );
    add("note", BlockSpec::Note { xywh: None }, Some("root"));
    add("plain", paragraph("alpha beta gamma"), Some("note"));
    add(
        "wrap",
        paragraph(&"wrap this line ".repeat(24)),
        Some("note"),
    );
    add("bidi", paragraph("abc שלום def 😀 中文"), Some("note"));
    add("bold", paragraph("bold tail"), Some("note"));
    add("empty", paragraph(""), Some("note"));
    add(
        "parent",
        list(ListType::Numbered, "parent item"),
        Some("note"),
    );
    add(
        "leaf",
        list(ListType::Numbered, "leaf item"),
        Some("parent"),
    );
    add(
        "code",
        BlockSpec::Code {
            text: "fn a() {}\n    b();".into(),
            language: Some("rust".into()),
            caption: String::new(),
        },
        Some("note"),
    );
    add("after", paragraph("after the code"), Some("note"));
    for index in 0..filler {
        add(&format!("p{index}"), paragraph("Body text"), Some("note"));
    }
    let bold = [TextDeltaOp::Retain {
        retain: 4,
        format: Some([("bold".to_string(), Any::True)].into_iter().collect()),
    }];
    page.apply_text_delta("bold", "prop:text", &bold, 0)
        .expect("bold");
    let embed = [
        TextDeltaOp::Retain {
            retain: 1,
            format: None,
        },
        TextDeltaOp::Insert {
            insert: TextInsert::Embed(vec![Any::True]),
            format: None,
        },
    ];
    page.apply_text_delta("bidi", "prop:text", &embed, 0)
        .expect("embed");
    page.stop_capturing().expect("end setup");
    doc
}

#[derive(Clone, Debug)]
enum Step {
    Caret(&'static str, u64),
    /// Anchor and focus of a text selection; a focus before the anchor selects backward.
    Select((&'static str, u64), (&'static str, u64)),
    /// `replace_and_mark_text_in_range` with the replaced range and the selected range.
    Mark(&'static str, Option<Range<usize>>, Option<Range<usize>>),
    Cancel,
    Commit(&'static str),
    Undo,
    /// A peer inserts `text` at `offset` of `block`.
    RemoteInsert(&'static str, u64, &'static str),
    /// A peer deletes `block`.
    RemoteDelete(&'static str),
    /// A named key (`left`, `escape`, `enter`, `backspace`) without modifiers.
    Key(&'static str),
    /// A press and release at the center of `block`.
    Click(&'static str),
}

fn apply(view: &Headless, step: &Step) {
    match step {
        Step::Caret(block, offset) => view.run(|view, w, cx| {
            view.select_document_range(
                DocumentSelection::caret(DocPoint::new(*block, *offset)),
                w,
                cx,
            )
        }),
        Step::Select((a, a_off), (f, f_off)) => view.run(|view, w, cx| {
            view.select_document_range(
                DocumentSelection {
                    anchor: DocPoint::new(*a, *a_off),
                    focus: DocPoint::new(*f, *f_off),
                },
                w,
                cx,
            )
        }),
        Step::Mark(text, range, selected) => view.run(|view, w, cx| {
            view.replace_and_mark_text_in_range(range.clone(), text, selected.clone(), w, cx)
        }),
        Step::Cancel => view.run(|view, w, cx| view.clear_composition(w, cx)),
        Step::Commit(text) => view.run(|view, w, cx| view.replace_text_in_range(None, text, w, cx)),
        Step::Undo => view.run(|view, w, cx| view.history(false, w, cx).expect("undo")),
        Step::RemoteInsert(block, offset, text) => remote(view, |peer| {
            let edit = [
                TextDeltaOp::Retain {
                    retain: *offset,
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text((*text).to_owned()),
                    format: None,
                },
            ];
            peer.apply_text_delta(block, "prop:text", &edit, 0)
                .expect("peer edit");
        }),
        Step::Key(key) => view.input(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers::default(),
                key: (*key).to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        })),
        Step::Click(block) => {
            view.frame();
            let position = view.run(|view, w, _| {
                let r = view
                    .flow_layout()
                    .expect("layout")
                    .block(block)
                    .expect("clicked block")
                    .rect();
                let (origin, size) = view.canvas_rect(w);
                let geometry = view.current_page_geometry(f32::from(size.width));
                point(
                    origin.x + px(geometry.column_x + r.x + r.w / 2.0),
                    origin.y + px(r.y + r.h / 2.0 - view.scroll_y),
                )
            });
            view.headless.simulate_click(position);
            view.platform.run_until_parked();
        }
        Step::RemoteDelete(block) => remote(view, |peer| {
            peer.delete_block_subtree("note", block, 0)
                .expect("peer delete");
        }),
    }
}

/// Apply an edit of a second editor of the page the way the room hands it in.
fn remote(view: &Headless, edit: impl FnOnce(&mut PageDocSession)) {
    let update = view.run(|view, _, _| {
        view.document()
            .workspace
            .page(HOME_PAGE_ID)
            .expect("page")
            .encode_update_v1()
            .expect("update")
    });
    let mut peer = PageDocSession::new(HOME_PAGE_ID, 4242).expect("peer");
    peer.apply_remote_update_v1(&update).expect("peer state");
    let before = peer.encode_state_vector_v1().expect("state vector");
    edit(&mut peer);
    let diff = peer.encode_diff_v1(&before).expect("peer diff");
    view.run(|view, _, cx| {
        view.edit_document(cx, |state| {
            state
                .workspace
                .page_mut(HOME_PAGE_ID)
                .expect("page")
                .apply_remote_update_v1(&diff)
                .expect("apply remote update");
        })
    });
}

/// Everything the user sees of the page and of the composition: every block box, the glyph
/// box of each UTF-16 unit of the composed block, the caret, the preedit underline, the
/// candidate window, hits on a grid over the composed block, the stored text, the local
/// commits, and the written state.
fn observed(view: &mut PlaygroundView, w: &mut Window, cx: &mut Context<PlaygroundView>) -> String {
    let layout = view.flow_layout().expect("layout");
    let mut out = String::new();
    for block in &layout.blocks {
        let r = block.rect();
        out += &format!(
            "{} {:?}\n",
            block.block_id,
            [r.x, r.y, r.w, r.h].map(f32::to_bits)
        );
    }
    let focus = view.visual_focus();
    if let Some(focus) = &focus
        && let Some(block) = layout.block(&focus.block_id)
    {
        let shown = view
            .display_text()
            .map(|t| t.encode_utf16().count())
            .unwrap_or(0) as u64;
        for unit in 0..shown {
            for r in PlaygroundView::world_spans(block, unit..unit + 1) {
                out += &format!(
                    "glyph {unit} {:?}\n",
                    [r.x, r.y, r.w, r.h].map(f32::to_bits)
                );
            }
        }
        if let Some(r) = block.caret_rect(focus.caret) {
            out += &format!("caret {:?}\n", [r.x, r.y, r.w, r.h].map(f32::to_bits));
        }
        let r = block.rect();
        for row in 0..6 {
            for col in 0..12 {
                let x = r.x + r.w * col as f32 / 11.0;
                let y = r.y + r.h * row as f32 / 5.0;
                out += &format!("hit {:?}\n", layout.hit_document(x, y));
            }
        }
    }
    if let Some((id, range)) = view.composed_range()
        && let Some(pre) = &view.editor.preedit
        && let Some(block) = layout.block(&id)
    {
        let end = range.start + pre.text.encode_utf16().count() as u64;
        for r in PlaygroundView::world_spans(block, range.start..end) {
            out += &format!("underline {:?}\n", [r.x, r.y, r.w, r.h].map(f32::to_bits));
        }
        let marked = view.marked_text_range(w, cx).expect("marked range");
        let c = view
            .bounds_for_range(marked, Bounds::default(), w, cx)
            .expect("candidate bounds");
        out += &format!(
            "candidate {:?}\n",
            [c.origin.x, c.origin.y, c.size.width, c.size.height].map(|v| f32::from(v).to_bits())
        );
    }
    if let Some(focus) = &focus {
        out += &format!("stored {:?}\n", view.block_text(&focus.block_id));
    }
    let written = view
        .document()
        .workspace
        .page(HOME_PAGE_ID)
        .expect("page")
        .encode_state_vector_v1()
        .expect("state vector");
    out += &format!("commits {} written {written:?}\n", view.local_commits());
    out
}

/// Run `steps` with a frame after each one (`TextPreedit` on the incremental pass), and again
/// with only one cold layout from the patched page copy after the last step.
fn run_both(doc: impl Fn() -> DocState, steps: &[Step]) -> (String, String, ShownPreedit) {
    let incremental = Headless::open(doc());
    for step in steps {
        apply(&incremental, step);
        incremental.frame();
    }
    let shown = incremental.run(|view, _, _| view.shown_preedit.clone());
    let a = incremental.run(observed);

    let cold = Headless::open(doc());
    for step in steps {
        apply(&cold, step);
    }
    // Without a previous layout no block is known to be shown, so the pass lays the
    // patched page copy out.
    let b = cold.run(|view, w, cx| {
        view.layout = None;
        view.flow = crate::block_flow::BlockFlow::new();
        let geometry = view.current_page_geometry(f32::from(w.viewport_size().width));
        assert!(view.ensure_layout(geometry.column_width, w).is_some());
        assert!(!matches!(
            view.shown_preedit,
            ShownPreedit::Block(_) | ShownPreedit::Range { .. }
        ));
        observed(view, w, cx)
    });
    (a, b, shown)
}

#[test]
fn leaf_block_preedit_matches_the_patched_page_copy() {
    use Step::*;
    let block = |id: &str| Some(ShownPreedit::Block(id.to_owned()));
    let page = Some(ShownPreedit::Page);
    let none = Some(ShownPreedit::None);
    // `None` leaves what the last step shows to the editor; both runs must still agree.
    let cases: Vec<(&str, Vec<Step>, Option<ShownPreedit>)> = vec![
        (
            "plain",
            vec![
                Caret("plain", 6),
                Mark("n", None, None),
                Mark("ni", None, None),
                Mark("你", None, None),
            ],
            block("plain"),
        ),
        (
            "selected",
            vec![
                Caret("plain", 6),
                Mark("nihao", None, Some(2..5)),
                Mark("你好", None, Some(0..1)),
            ],
            block("plain"),
        ),
        (
            "backward",
            vec![Select(("plain", 10), ("plain", 6)), Mark("ni", None, None)],
            block("plain"),
        ),
        (
            "emoji",
            vec![Caret("bidi", 9), Mark("😀😀", None, Some(2..4))],
            block("bidi"),
        ),
        (
            "same text, new range",
            vec![
                Caret("plain", 6),
                Mark("ab", None, None),
                Cancel,
                Mark("ab", Some(0..2), None),
            ],
            block("plain"),
        ),
        (
            "wrap",
            vec![
                Caret("wrap", 30),
                Mark("x", None, None),
                Mark(
                    "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
                    None,
                    None,
                ),
            ],
            block("wrap"),
        ),
        (
            "bold",
            vec![Caret("bold", 4), Mark("er", None, None)],
            block("bold"),
        ),
        (
            "empty",
            vec![Caret("empty", 0), Mark("你", None, None)],
            block("empty"),
        ),
        (
            "list leaf",
            vec![Caret("leaf", 4), Mark("ni", None, None)],
            block("leaf"),
        ),
        (
            "code",
            vec![Caret("code", 3), Mark("ni", None, None)],
            block("code"),
        ),
        (
            "list parent",
            vec![Caret("parent", 6), Mark("ni", None, None)],
            page.clone(),
        ),
        (
            "title",
            vec![Caret("root", 3), Mark("ni", None, None)],
            page.clone(),
        ),
        (
            "cross block",
            vec![Select(("plain", 6), ("bold", 2)), Mark("ni", None, None)],
            Some(ShownPreedit::Range {
                block_id: "plain".into(),
                hidden: vec!["wrap".into(), "bidi".into(), "bold".into()],
            }),
        ),
        (
            "cancel",
            vec![Caret("plain", 6), Mark("nihao", None, None), Cancel],
            none.clone(),
        ),
        (
            "commit",
            vec![Caret("plain", 6), Mark("nihao", None, None), Commit("你好")],
            none.clone(),
        ),
        (
            "commit markdown",
            vec![Caret("empty", 0), Mark("**", None, None), Commit("**b** ")],
            none.clone(),
        ),
        (
            "undo while composing",
            vec![Caret("plain", 6), Commit("x"), Mark("ni", None, None), Undo],
            none.clone(),
        ),
        (
            "remote insert before, same block",
            vec![
                Caret("plain", 6),
                Mark("ni", None, None),
                RemoteInsert("plain", 0, "peer "),
                Mark("nihao", None, None),
            ],
            block("plain"),
        ),
        (
            "remote insert, other block",
            vec![
                Caret("plain", 6),
                Mark("ni", None, None),
                RemoteInsert("after", 0, "peer "),
                Mark("nihao", None, None),
            ],
            block("plain"),
        ),
        (
            "remote delete of the target",
            vec![
                Caret("plain", 6),
                Mark("ni", None, None),
                RemoteDelete("plain"),
            ],
            none.clone(),
        ),
    ];
    for (name, steps, expected) in cases {
        let (incremental, cold, shown) = run_both(|| kinds_doc(0), &steps);
        if let Some(expected) = expected {
            assert_eq!(shown, expected, "{name}: shown preedit");
        }
        assert_eq!(incremental, cold, "{name}: {steps:?}");
    }
    let exits = [
        Key("left"),
        Key("escape"),
        Key("enter"),
        Key("backspace"),
        Click("after"),
    ];
    for exit in exits {
        let steps = [Caret("plain", 6), Mark("ni", None, None), exit];
        let (incremental, cold, _) = run_both(|| kinds_doc(0), &steps);
        assert_eq!(incremental, cold, "{steps:?}");
    }
}

#[test]
fn leaf_block_preedit_in_a_1k_page_copies_no_page_and_replaces_one_body_in_place() {
    let view = Headless::open(kinds_doc(1_000));
    apply(&view, &Step::Caret("p500", 5));
    view.frame();
    let buffer = |view: &PlaygroundView| view.flow_layout().expect("layout").blocks.as_ptr();
    let (blocks, start) = view.run(|view, _, _| {
        (
            view.flow_layout().expect("layout").blocks.len(),
            buffer(view),
        )
    });
    for (update, text) in ["ni", "nihao", "你", "你好", "你好", "你好吗"]
        .into_iter()
        .cycle()
        .take(24)
        .enumerate()
    {
        let before = PAGE_SNAPSHOT_CLONES.with(Cell::get);
        apply(&view, &Step::Mark(text, None, None));
        view.frame();
        let copies = PAGE_SNAPSHOT_CLONES.with(Cell::get) - before;
        let (laid_out, reused, shown, at) = view.run(|view, _, _| {
            let layout = view.flow_layout().expect("layout");
            (
                layout.stats.laid_out,
                layout.stats.reused,
                view.shown_preedit.clone(),
                buffer(view),
            )
        });
        assert_eq!(copies, 0, "update {update}");
        assert_eq!(at, start, "update {update}: the body is replaced in place");
        assert_eq!(shown, ShownPreedit::Block("p500".into()), "update {update}");
        // The same text again (only the selected range changes) reuses the body.
        let changed = usize::from(update % 6 != 4);
        assert_eq!(
            (laid_out, reused),
            (changed, blocks - changed),
            "update {update}"
        );
    }
    let before = PAGE_SNAPSHOT_CLONES.with(Cell::get);
    apply(&view, &Step::Cancel);
    view.frame();
    let after = PAGE_SNAPSHOT_CLONES.with(Cell::get);
    let (laid_out, shown) = view.run(|view, _, _| {
        (
            view.flow_layout().expect("layout").stats.laid_out,
            view.shown_preedit.clone(),
        )
    });
    assert_eq!(
        (after - before, laid_out, shown),
        (0, 1, ShownPreedit::None)
    );
}

/// `kinds_doc` with a one-cell table and a database with one rich-text cell after `after`.
fn cells_doc() -> DocState {
    let mut doc = kinds_doc(1_000);
    let page = doc.workspace.page_mut(HOME_PAGE_ID).expect("page");
    page.add_block(
        "table",
        BlockSpec::Table {
            rows: vec![vec!["Table text".into()]],
        },
        Some("note"),
        Some(9),
        0,
    )
    .expect("table");
    page.add_block(
        "db",
        BlockSpec::Database(DatabaseSpec {
            title: "Tasks".into(),
            columns: vec![DatabaseColumnSpec {
                id: "rich-text".into(),
                column_type: "rich-text".into(),
                name: "rich-text".into(),
                data: json!({}),
            }],
            views: vec![DatabaseViewSpec {
                id: "view".into(),
                name: "Table".into(),
                mode: "table".into(),
                raw: json!({}),
            }],
            cells: [(
                "row".into(),
                [(
                    "rich-text".into(),
                    DatabaseCellSpec::RichText("Cell text".into()),
                )]
                .into(),
            )]
            .into(),
        }),
        Some("note"),
        Some(10),
        0,
    )
    .expect("database");
    page.add_block("row", paragraph("Row title"), Some("db"), None, 0)
        .expect("database row");
    page.stop_capturing().expect("end setup");
    doc
}

/// Compositions that keep the patched page copy: a table cell, a rich-text database cell and
/// the text of a note edited on the Edgeless canvas. Each update copies the page once.
#[test]
fn table_database_and_edgeless_compositions_keep_the_page_copy() {
    for case in ["table cell", "database cell", "edgeless note"] {
        let view = Headless::open(cells_doc());
        view.run(|view, w, cx| match case {
            "table cell" => {
                let BlockContent::Table(table) = &view
                    .page_snapshot()
                    .expect("snapshot")
                    .block("table")
                    .expect("table")
                    .content
                else {
                    panic!("expected a table");
                };
                let (row, column) = table.cells.keys().next().cloned().expect("table cell");
                view.focus_table_cell("table".into(), row, column, None, w, cx);
            }
            "database cell" => view.update_database_authoring(
                "db",
                |auth| {
                    auth.active_cell = Some(ActiveCellEditor {
                        row_id: "row".into(),
                        column_id: "rich-text".into(),
                        col_type: "rich-text".into(),
                        draft: "Cell text".into(),
                        error: None,
                        select_filter: String::new(),
                        calendar_day_index: None,
                    })
                },
                cx,
            ),
            _ => view.set_mode_immediate(PlaygroundMode::Edgeless, cx),
        });
        view.frame();
        if case == "edgeless note" {
            view.run(|view, w, cx| {
                view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                assert!(view.edgeless_begin_inline_edit("note", w, cx));
            });
            view.frame();
            apply(&view, &Step::Caret("plain", 6));
            view.frame();
        }
        for text in ["ni", "nihao", "你", "你好"] {
            let before = PAGE_SNAPSHOT_CLONES.with(Cell::get);
            apply(&view, &Step::Mark(text, None, None));
            view.frame();
            let copies = PAGE_SNAPSHOT_CLONES.with(Cell::get) - before;
            let laid_out = view.run(|view, _, _| view.flow_layout().map(|l| l.stats.laid_out));
            assert_eq!((copies, laid_out), (1, Some(1)), "{case}: {text}");
        }
    }
}
