use std::{ops::Range, rc::Rc};

use blocksuite_editor::{overlays::LayoutCacheKey, rich_text::DecorationKind};
use blocksuite_playground_doc::{
    DocResult,
    comment::{comment_quote, comment_spans, inline_comment_key},
    session::{PageDocSession, SelectionSnapshot},
};
use ui::{Context, Pixels, Point, Window, point, px};
use y_octo::{Any, SessionCommit, TextAttributes};

use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{FlowKind, FlowLayout},
};

type StartComment = Rc<dyn Fn(CommentSelection, &mut ui::App)>;
type FocusComment = Rc<dyn Fn(String, &mut ui::App)>;

#[derive(Clone)]
pub struct CommentSelection {
    pub document_id: String,
    pub block_id: String,
    pub utf16_range: Range<u64>,
    pub quote: String,
    position: SelectionSnapshot,
}

impl CommentSelection {
    /// Mark the selected text of `page` with comment `id`. Resolve the captured Y.Text
    /// positions against the live page so intervening edits cannot point it at another block.
    /// Returns `None` when the selected text no longer exists.
    pub fn attach(
        &self,
        page: &mut PageDocSession,
        id: &str,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        if id.is_empty() {
            return Ok(None);
        }
        let Some(positions) = page.resolve_selection_snapshot(&self.position)? else {
            return Ok(None);
        };
        if positions.anchor.0 != self.block_id || positions.focus.0 != self.block_id {
            return Ok(None);
        }
        let start = positions.anchor.1.min(positions.focus.1);
        let end = positions.anchor.1.max(positions.focus.1);
        if start == end {
            return Ok(None);
        }
        page.format_text_untracked(
            &self.block_id,
            "prop:text",
            start,
            end - start,
            TextAttributes::from([(inline_comment_key(id), Any::True)]),
        )
    }
}

struct CommentBlockEntry {
    index: usize,
    top: f32,
    prefix_max_bottom: f32,
}

struct CommentHitIndex {
    doc_epoch: u64,
    key: LayoutCacheKey,
    entries: Vec<CommentBlockEntry>,
    y_ordered: bool,
}

impl CommentHitIndex {
    fn build(doc_epoch: u64, doc_rev: u64, layout: &Rc<FlowLayout>) -> Self {
        let mut entries = Vec::new();
        let mut y_ordered = true;
        let mut prev_top = f32::NEG_INFINITY;
        let mut max_bottom = f32::NEG_INFINITY;
        for (index, block) in layout.blocks.iter().enumerate() {
            let has_comment = block.body.text.as_ref().is_some_and(|text| {
                text.layout
                    .decorations()
                    .iter()
                    .any(|decoration| matches!(decoration.kind, DecorationKind::Comment(_)))
            });
            if !has_comment {
                continue;
            }
            let rect = block.rect();
            let top = rect.y;
            let bottom = rect.bottom();
            if !top.is_finite() || !bottom.is_finite() || top < prev_top {
                y_ordered = false;
            } else {
                prev_top = top;
            }
            max_bottom = max_bottom.max(bottom);
            entries.push(CommentBlockEntry {
                index,
                top,
                prefix_max_bottom: max_bottom,
            });
        }
        Self {
            doc_epoch,
            key: LayoutCacheKey::new(doc_rev, layout),
            entries,
            y_ordered,
        }
    }

    fn matches(&self, doc_epoch: u64, doc_rev: u64, layout: &Rc<FlowLayout>) -> bool {
        self.doc_epoch == doc_epoch && self.key.matches(doc_rev, layout)
    }

    fn candidates_for_y(&self, y: f32) -> &[CommentBlockEntry] {
        if self.entries.is_empty() {
            return &[];
        }
        if !self.y_ordered {
            return &self.entries;
        }
        let end = self.entries.partition_point(|entry| entry.top <= y);
        let start = self.entries[..end].partition_point(|entry| entry.prefix_max_bottom <= y);
        &self.entries[start..end]
    }
}

#[derive(Default)]
pub(crate) struct CommentHooks {
    pub(crate) focused: Option<Rc<str>>,
    start: Option<StartComment>,
    focus: Option<FocusComment>,
    press: Option<String>,
    hit_index: Option<CommentHitIndex>,
}

impl PlaygroundView {
    pub fn set_comment_handlers(
        &mut self,
        start: Option<StartComment>,
        focus: Option<FocusComment>,
    ) {
        self.comment_hooks.start = start;
        self.comment_hooks.focus = focus;
    }

    pub fn set_focused_comment(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        if self.comment_hooks.focused.as_deref() != id {
            self.comment_hooks.focused = id.map(Rc::from);
            cx.notify();
        }
    }

    fn comment_block_id(&self) -> Option<&str> {
        if self.mode != PlaygroundMode::Page || self.page_readonly || self.editor.preedit.is_some()
        {
            return None;
        }
        let selection = self.editor.selection.as_ref()?;
        if selection.anchor.block_id != selection.focus.block_id || selection.empty() {
            return None;
        }
        let id = selection.anchor.block_id.as_str();
        let layout = self.flow_layout()?;
        let block = layout.block(id)?;
        if !matches!(block.body.kind, FlowKind::Paragraph(_) | FlowKind::List(_)) {
            return None;
        }
        Some(id)
    }

    pub(crate) fn can_comment_selection(&self) -> bool {
        self.comment_hooks.start.is_some() && self.comment_block_id().is_some()
    }

    pub(crate) fn request_comment_selection(&self, cx: &mut Context<Self>) {
        let Some(block_id) = self.comment_block_id() else {
            return;
        };
        if let Some(start) = &self.comment_hooks.start
            && let Some(document_id) = &self.page_id
            && let Some(page) = self.page()
            && let Some(position) = self.selection_snapshot()
            && let Ok(Some(resolved)) = page.resolve_selection_snapshot(&position)
            && resolved.anchor.0 == block_id
            && resolved.focus.0 == block_id
            && let Ok((text, _)) = page.read_editable_text(block_id)
        {
            let from = resolved.anchor.1.min(resolved.focus.1);
            let to = resolved.anchor.1.max(resolved.focus.1);
            if from == to {
                return;
            }
            let utf16_range = from..to;
            let quote = comment_quote(&text.delta, utf16_range.clone());
            start(
                CommentSelection {
                    document_id: document_id.clone(),
                    block_id: block_id.to_owned(),
                    utf16_range,
                    position,
                    quote,
                },
                cx,
            );
        }
    }

    /// Apply the mark after the server has created the comment without adding an undo step.
    pub fn attach_comment(
        &mut self,
        selection: &CommentSelection,
        id: &str,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if self.page_readonly
            || self.mode != PlaygroundMode::Page
            || self.page_id.as_deref() != Some(selection.document_id.as_str())
        {
            return Ok(false);
        }
        let page = self.page_mut()?;
        let commit = selection.attach(page, id)?;
        if let Some(commit) = commit {
            self.send_page_update(&selection.document_id, commit.update);
            self.refresh_document();
            cx.notify();
            return Ok(true);
        }
        Ok(false)
    }

    pub fn update_comment_mark(
        &mut self,
        document_id: &str,
        id: &str,
        open: Option<bool>,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if self.page_readonly || self.page_id.as_deref() != Some(document_id) {
            return Ok(false);
        }
        let key = inline_comment_key(id);
        let value = match open {
            Some(true) => Any::True,
            Some(false) => Any::False,
            None => Any::Null,
        };
        let spans = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.root.as_ref())
            .map(|root| comment_spans(root, &key, &value))
            .unwrap_or_default();
        if spans.is_empty() {
            return Ok(false);
        }
        let commit = self.page_mut()?.untracked_edit(|page| {
            for (block, start, length) in &spans {
                page.format_text_untracked(
                    block,
                    "prop:text",
                    *start,
                    *length,
                    TextAttributes::from([(key.clone(), value.clone())]),
                )?;
            }
            Ok(())
        })?;
        if let Some(commit) = commit {
            self.send_page_update(document_id, commit.update);
            self.refresh_document();
            cx.notify();
            return Ok(true);
        }
        Ok(false)
    }

    fn ensure_comment_hit_index(&mut self, layout: &Rc<FlowLayout>) -> &CommentHitIndex {
        let doc_epoch = self.doc_epoch;
        let doc_rev = self.doc_rev;
        if self
            .comment_hooks
            .hit_index
            .as_ref()
            .is_some_and(|index| !index.matches(doc_epoch, doc_rev, layout))
        {
            self.comment_hooks.hit_index = None;
        }
        self.comment_hooks
            .hit_index
            .get_or_insert_with(|| CommentHitIndex::build(doc_epoch, doc_rev, layout))
    }

    pub fn scroll_to_comment(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let Some(layout) = self.flow_layout() else {
            return false;
        };
        let block_id = {
            let index = self.ensure_comment_hit_index(&layout);
            index.entries.iter().find_map(|entry| {
                let block = layout.blocks.get(entry.index)?;
                let text = block.body.text.as_ref()?;
                text.layout
                    .decorations()
                    .iter()
                    .any(|decoration| {
                        matches!(&decoration.kind, DecorationKind::Comment(anchors)
                        if anchors.iter().any(|(anchor, _)| anchor == id))
                    })
                    .then(|| block.block_id.clone())
            })
        };
        // The layout has no block below a collapsed block: read the anchor from the document.
        let block_id = block_id.or_else(|| {
            let root = self.snapshot.as_ref()?.root.as_ref()?;
            let spans = comment_spans(root, &inline_comment_key(id), &Any::Null);
            spans.into_iter().next().map(|(block_id, ..)| block_id)
        });
        let Some(block_id) = block_id else {
            return false;
        };
        self.set_focused_comment(Some(id), cx);
        self.scroll_to_block(&block_id, cx)
    }

    fn comment_hit(&mut self, position: Point<Pixels>, window: &Window) -> Option<String> {
        let layout = self.flow_layout()?;
        if self.ensure_comment_hit_index(&layout).entries.is_empty() {
            return None;
        }
        let (_, size) = self.canvas_rect(window);
        let geometry = self.current_page_geometry(f32::from(size.width));
        let (x, y) = self.window_to_page_world(position, geometry.column_x);
        let anchors = {
            let index = self.ensure_comment_hit_index(&layout);
            index.candidates_for_y(y).iter().find_map(|entry| {
                let block = layout.blocks.get(entry.index)?;
                if !block.rect().contains(x, y) {
                    return None;
                }
                let text = block.body.text.as_ref()?;
                let local = point(px(x - block.x - text.x), px(y - block.y - text.y));
                text.layout.decorations().iter().find_map(|decoration| {
                    if let DecorationKind::Comment(anchors) = &decoration.kind
                        && decoration.bounds.contains(&local)
                    {
                        Some(anchors)
                    } else {
                        None
                    }
                })
            })?
        };
        let focused = self.comment_hooks.focused.as_deref();
        let mut open = anchors.iter().filter(|(_, open)| *open);
        let first = open.next()?;
        let next = if let Some(focused) = focused {
            if first.0 == focused || open.by_ref().any(|(id, _)| id == focused) {
                open.next().unwrap_or(first)
            } else {
                first
            }
        } else {
            first
        };
        Some(next.0.clone())
    }

    pub(crate) fn press_comment(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        enabled: bool,
    ) {
        self.comment_hooks.press = (enabled && self.comment_hooks.focus.is_some())
            .then(|| self.comment_hit(position, window))
            .flatten();
    }

    pub(crate) fn release_comment(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pressed) = self.comment_hooks.press.take()
            && !self.editor.drag_moved
            && self.mode == PlaygroundMode::Page
            && self.comment_hit(position, window).as_ref() == Some(&pressed)
            && let Some(focus) = self.comment_hooks.focus.clone()
        {
            self.set_focused_comment(Some(&pressed), cx);
            focus(pressed, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        comment::inline_comments,
        schema::{BlockSpec, ParagraphType},
    };
    use ui::{AppContext as _, Application, HeadlessPlatform};
    use y_octo::{TextDeltaOp, TextInsert};

    use super::*;

    #[test]
    fn comment_selection_writes_only_on_attach_and_undo_preserves_bold() {
        let app =
            Application::with_platform(HeadlessPlatform::new(32, 32, 1.0)).run_embedded(|_| {});
        app.update(|cx| {
            let view = cx.new(PlaygroundView::new);
            view.update(cx, |view, cx| {
                let doc_id = view.page_id.clone().expect("showcase page");
                let page = view.page_mut().expect("page");
                let snapshot = page.read_page_snapshot().expect("page snapshot");
                let root = snapshot.root.as_ref().expect("root");
                let note = root
                    .children
                    .iter()
                    .find(|child| {
                        matches!(
                            child.content,
                            blocksuite_playground_doc::read::BlockContent::Note { .. }
                        )
                    })
                    .expect("showcase note");
                let id = "comment-test-anchor";
                page.add_block(
                    id,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "a😀b".into(),
                    },
                    Some(&note.id),
                    None,
                    1,
                )
                .expect("add anchor paragraph");
                page.format_text(
                    id,
                    "prop:text",
                    0,
                    4,
                    TextAttributes::from([("bold".into(), Any::True)]),
                    2,
                )
                .expect("format test paragraph");
                page.stop_capturing().expect("isolate setup");
                page.insert_text(id, "prop:text", 4, "!", 3)
                    .expect("tracked edit after setup");

                let before = page.encode_update_v1().expect("state before draft");
                let selection = CommentSelection {
                    document_id: doc_id.clone(),
                    block_id: id.into(),
                    utf16_range: 1..3,
                    quote: "😀".into(),
                    position: page
                        .capture_selection_snapshot(id, 1, id, 3)
                        .expect("draft position"),
                };
                assert_eq!(page.encode_update_v1().expect("state after draft"), before);
                assert!(
                    view.attach_comment(&selection, "thread", cx)
                        .expect("attach")
                );
                let page = view.page_mut().expect("page");
                let (rich, _) = page.read_editable_text(id).expect("anchored text");
                let inserts: Vec<_> = rich
                    .delta
                    .iter()
                    .filter_map(|operation| {
                        if let TextDeltaOp::Insert {
                            insert: TextInsert::Text(text),
                            format: Some(attrs),
                        } = operation
                        {
                            Some((
                                text.as_str(),
                                attrs.get("bold"),
                                inline_comments(attrs).collect::<Vec<_>>(),
                            ))
                        } else {
                            None
                        }
                    })
                    .collect();
                assert_eq!(
                    inserts,
                    [
                        ("a", Some(&Any::True), vec![]),
                        ("😀", Some(&Any::True), vec![("thread", true)]),
                        ("b!", Some(&Any::True), vec![]),
                    ]
                );
                // Untracked attach skips the undo stack, so undo reverts the tracked "!" edit
                // while preserving both bold and the attached comment mark.
                assert!(page.undo().expect("undo").is_some());
                let (rich, _) = page.read_editable_text(id).expect("after undo");
                assert_eq!(rich.plain, "a😀b");
                assert_eq!(
                    rich.delta,
                    vec![
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text("a".into()),
                            format: Some(TextAttributes::from([("bold".into(), Any::True)])),
                        },
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text("😀".into()),
                            format: Some(TextAttributes::from([
                                ("bold".into(), Any::True),
                                (inline_comment_key("thread"), Any::True),
                            ])),
                        },
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text("b".into()),
                            format: Some(TextAttributes::from([("bold".into(), Any::True)])),
                        },
                    ]
                );
                assert!(page.can_redo());

                for (open, expected) in [(Some(false), vec![("thread", false)]), (None, vec![])] {
                    assert!(
                        view.update_comment_mark(&doc_id, "thread", open, cx)
                            .expect("update mark")
                    );
                    let page = view.page().expect("page");
                    assert!(page.can_redo());
                    let (rich, _) = page.read_editable_text(id).expect("updated text");
                    let found: Vec<_> = rich
                        .delta
                        .iter()
                        .filter_map(|op| match op {
                            TextDeltaOp::Insert {
                                format: Some(attrs),
                                ..
                            } => Some(inline_comments(attrs).collect::<Vec<_>>()),
                            _ => None,
                        })
                        .flatten()
                        .collect();
                    assert_eq!(found, expected);
                }

                let page = view.page_mut().expect("page");
                assert!(page.redo().expect("redo").is_some());
                let (rich, _) = page.read_editable_text(id).expect("after redo");
                assert_eq!(rich.plain, "a😀b!");
            });
        });
    }

    fn note_id_of(view: &PlaygroundView) -> String {
        let page = view.page().expect("page");
        let snapshot = page.read_page_snapshot().expect("page snapshot");
        let root = snapshot.root.as_ref().expect("root");
        root.children
            .iter()
            .find(|child| {
                matches!(
                    child.content,
                    blocksuite_playground_doc::read::BlockContent::Note { .. }
                )
            })
            .expect("showcase note")
            .id
            .clone()
    }

    fn world_to_window(view: &PlaygroundView, window: &Window, wx: f32, wy: f32) -> Point<Pixels> {
        let (origin, size) = view.canvas_rect(window);
        let geometry = view.current_page_geometry(f32::from(size.width));
        point(
            origin.x + px(geometry.column_x + wx),
            origin.y + px(wy - view.scroll_y),
        )
    }

    #[test]
    fn comment_selection_aligns_quote_crdt_mark_and_hit_across_embeds_and_references() {
        use std::cell::RefCell;

        use crate::{
            PlaygroundOptions,
            editor_session::{DocPoint, DocumentSelection},
            tests::open,
        };

        let reference_attrs = || {
            TextAttributes::from([(
                "reference".into(),
                Any::Object(Box::new(
                    [
                        ("type".into(), Any::String("LinkedPage".into())),
                        ("pageId".into(), Any::String("doc-target".into())),
                        (
                            "title".into(),
                            Any::String("Quarterly Architecture Plan".into()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                )),
            )])
        };
        let mention_embed = || {
            Any::Object(Box::new(
                [
                    ("type".into(), Any::String("mention".into())),
                    ("member".into(), Any::String("member-1".into())),
                ]
                .into_iter()
                .collect(),
            ))
        };

        let cases: [(&str, Vec<TextDeltaOp>, Range<u64>, bool); 3] = [
            (
                "leading_embed",
                vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Embed(vec![Any::True]),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("alpha beta".into()),
                        format: None,
                    },
                ],
                6..10,
                false,
            ),
            (
                "leading_expanded_reference",
                vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(reference_attrs()),
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("alpha beta".into()),
                        format: None,
                    },
                ],
                6..10,
                true,
            ),
            (
                "leading_embed_and_reference",
                vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Embed(vec![mention_embed()]),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(reference_attrs()),
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("alpha beta".into()),
                        format: None,
                    },
                ],
                7..11,
                true,
            ),
        ];

        let session = open(960, 640, PlaygroundOptions::default());
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    let note_id = note_id_of(view);
                    let captured = Rc::new(RefCell::new(None::<CommentSelection>));
                    let focused = Rc::new(RefCell::new(None::<String>));
                    let captured_cb = captured.clone();
                    let focused_cb = focused.clone();
                    view.set_comment_handlers(
                        Some(Rc::new(move |selection, _| {
                            *captured_cb.borrow_mut() = Some(selection);
                        })),
                        Some(Rc::new(move |id, _| {
                            *focused_cb.borrow_mut() = Some(id);
                        })),
                    );

                    for (idx, (name, delta, expected_range, expect_ref_chip)) in
                        cases.iter().enumerate()
                    {
                        let block_id = format!("comment-embed-case-{idx}");
                        let thread_id = format!("thread-{name}");
                        let page = view.page_mut().expect("page");
                        page.add_block(
                            &block_id,
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: String::new(),
                            },
                            Some(&note_id),
                            None,
                            (idx as u64 + 1) * 10,
                        )
                        .expect("add case paragraph");
                        page.apply_text_delta(
                            &block_id,
                            "prop:text",
                            delta,
                            (idx as u64 + 1) * 10 + 1,
                        )
                        .expect("apply case delta");
                        view.refresh_document();

                        let (_, size) = view.canvas_rect(window);
                        let col_w = view
                            .current_page_geometry(f32::from(size.width))
                            .column_width;
                        let layout = view.ensure_layout(col_w, window).expect("layout");
                        let block = layout.block(&block_id).expect("laid out case block");
                        let text_box = block.body.text.as_ref().expect("block text");
                        if *expect_ref_chip {
                            let chip = text_box
                                .layout
                                .decorations()
                                .iter()
                                .find(|d| matches!(d.kind, DecorationKind::ReferenceChip(_)))
                                .expect("expanded inline reference chip");
                            assert!(
                                f32::from(chip.bounds.size.width) > 40.0,
                                "case={name}: reference chip should expand beyond a single space"
                            );
                        }

                        // Verify visual hit-testing on the laid-out `" bet"` glyphs yields the
                        // exact physical Y.Text UTF-16 range.
                        let spans = text_box.layout.selection_spans(
                            expected_range.start as usize,
                            expected_range.end as usize,
                        );
                        assert_eq!(spans.len(), 1, "case={name}: single-line selection");
                        let (line, x0, x1) = spans[0];
                        let mid_y = block.y
                            + text_box.y
                            + (line as f32 + 0.5) * text_box.layout.line_height();
                        let hit_start = block
                            .hit_text(block.x + text_box.x + x0 + 0.5, mid_y)
                            .expect("hit selection start");
                        let hit_end = block
                            .hit_text(block.x + text_box.x + x1 - 0.5, mid_y)
                            .expect("hit selection end");
                        assert_eq!(
                            hit_start.utf16_offset..hit_end.utf16_offset,
                            *expected_range,
                            "case={name}: visual hit range must match physical Y.Text range"
                        );

                        *captured.borrow_mut() = None;
                        view.editor.selection = Some(DocumentSelection {
                            anchor: DocPoint::new(&block_id, hit_start.utf16_offset),
                            focus: DocPoint::new(&block_id, hit_end.utf16_offset),
                        });
                        view.request_comment_selection(cx);
                        let selection = captured
                            .borrow_mut()
                            .take()
                            .expect("comment selection emitted");
                        assert_eq!(selection.utf16_range, *expected_range, "case={name}");
                        assert_eq!(selection.quote, " bet", "case={name}: quote mismatch");

                        assert!(
                            view.attach_comment(&selection, &thread_id, cx)
                                .expect("attach comment"),
                            "case={name}"
                        );

                        // Verify the CRDT Y.Text mark landed on the exact `" bet"` span.
                        let (rich, _) = view
                            .page()
                            .expect("page")
                            .read_editable_text(&block_id)
                            .expect("read commented text");
                        let mut marked_ranges = Vec::new();
                        let mut marked_text = String::new();
                        let mut offset = 0u64;
                        for op in &rich.delta {
                            if let TextDeltaOp::Insert { insert, format } = op {
                                let len = match insert {
                                    TextInsert::Text(s) => s.encode_utf16().count() as u64,
                                    TextInsert::Embed(e) => e.len() as u64,
                                };
                                if format.as_ref().is_some_and(|attrs| {
                                    inline_comments(attrs).any(|(id, open)| id == thread_id && open)
                                }) {
                                    marked_ranges.push(offset..offset + len);
                                    if let TextInsert::Text(s) = insert {
                                        marked_text.push_str(s);
                                    }
                                }
                                offset += len;
                            }
                        }
                        assert_eq!(
                            marked_ranges,
                            vec![expected_range.clone()],
                            "case={name}: Y.Text marked UTF-16 range mismatch"
                        );
                        assert_eq!(
                            marked_text, " bet",
                            "case={name}: Y.Text marked text mismatch"
                        );

                        // Re-render and verify comment decoration range and click hit-test.
                        let layout = view.ensure_layout(col_w, window).expect("re-layout");
                        let block = layout.block(&block_id).expect("re-laid block");
                        let text_box = block.body.text.as_ref().expect("block text");
                        let dec = text_box
                            .layout
                            .decorations()
                            .iter()
                            .find(|d| {
                                matches!(&d.kind, DecorationKind::Comment(anchors)
                                    if anchors.iter().any(|(id, open)| id == &thread_id && *open))
                            })
                            .expect("rendered comment decoration");
                        assert_eq!(
                            dec.source_utf16, *expected_range,
                            "case={name}: rendered decoration range mismatch"
                        );
                        assert_eq!(
                            comment_quote(&rich.delta, dec.source_utf16.clone()),
                            " bet",
                            "case={name}: rendered decoration text mismatch"
                        );

                        let center_wx = block.x
                            + text_box.x
                            + f32::from(dec.bounds.origin.x + dec.bounds.size.width * 0.5);
                        let center_wy = block.y
                            + text_box.y
                            + f32::from(dec.bounds.origin.y + dec.bounds.size.height * 0.5);
                        let click = world_to_window(view, window, center_wx, center_wy);
                        *focused.borrow_mut() = None;
                        view.press_comment(click, window, true);
                        view.release_comment(click, window, cx);
                        assert_eq!(
                            focused.borrow().as_deref(),
                            Some(thread_id.as_str()),
                            "case={name}: clicking rendered comment highlight must focus thread"
                        );
                    }
                })
                .expect("window update");
        });
    }

    #[test]
    fn comment_hit_skips_empty_pages_and_binary_searches_thousand_block_tail() {
        use std::cell::RefCell;

        use crate::{PlaygroundOptions, tests::open};

        let session = open(960, 640, PlaygroundOptions::default());
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    let note_id = note_id_of(view);
                    let focused = Rc::new(RefCell::new(None::<String>));
                    let focused_cb = focused.clone();
                    view.set_comment_handlers(
                        None,
                        Some(Rc::new(move |id, _| {
                            *focused_cb.borrow_mut() = Some(id);
                        })),
                    );

                    let total = 1000usize;
                    {
                        let page = view.page_mut().expect("page");
                        for i in 0..total {
                            let id = format!("bulk-comment-p-{i}");
                            page.add_block(
                                &id,
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: format!("paragraph {i} body"),
                                },
                                Some(&note_id),
                                None,
                                (i as u64) + 10,
                            )
                            .expect("add bulk paragraph");
                        }
                    }
                    view.refresh_document();

                    let (_, size) = view.canvas_rect(window);
                    let col_w = view
                        .current_page_geometry(f32::from(size.width))
                        .column_width;
                    let layout = view.ensure_layout(col_w, window).expect("1k layout");
                    assert!(layout.blocks.len() >= total);

                    // 1. Zero-comment page: builds empty index once and O(1)-skips all clicks.
                    for probe in [
                        "bulk-comment-p-0",
                        "bulk-comment-p-500",
                        "bulk-comment-p-999",
                    ] {
                        let blk = layout.block(probe).expect("probe block");
                        let click = world_to_window(
                            view,
                            window,
                            blk.x + 20.0,
                            blk.y + blk.body.height * 0.5,
                        );
                        assert_eq!(view.comment_hit(click, window), None);
                    }
                    let empty_index = view
                        .comment_hooks
                        .hit_index
                        .as_ref()
                        .expect("cached hit index");
                    assert!(empty_index.entries.is_empty());
                    assert!(empty_index.y_ordered);
                    assert!(empty_index.matches(view.doc_epoch, view.doc_rev, &layout));

                    // 2. Attach comments on block 0, block 500, and the tail block 999.
                    let commented_ids = [
                        ("bulk-comment-p-0", "first-thread"),
                        ("bulk-comment-p-500", "mid-thread"),
                        ("bulk-comment-p-999", "tail-thread"),
                    ];
                    for (block_id, thread_id) in commented_ids {
                        let page = view.page_mut().expect("page");
                        page.format_text_untracked(
                            block_id,
                            "prop:text",
                            0,
                            9,
                            TextAttributes::from([(inline_comment_key(thread_id), Any::True)]),
                        )
                        .expect("mark comment");
                    }
                    view.refresh_document();
                    let layout = view.ensure_layout(col_w, window).expect("commented layout");

                    // Click the tail block (999) and verify binary-search hit & focus callback.
                    let tail_block = layout.block("bulk-comment-p-999").expect("tail block");
                    let tail_text = tail_block.body.text.as_ref().expect("tail text");
                    let tail_dec = tail_text
                        .layout
                        .decorations()
                        .iter()
                        .find(|d| matches!(d.kind, DecorationKind::Comment(_)))
                        .expect("tail comment decoration");
                    let tail_click = world_to_window(
                        view,
                        window,
                        tail_block.x
                            + tail_text.x
                            + f32::from(
                                tail_dec.bounds.origin.x + tail_dec.bounds.size.width * 0.5,
                            ),
                        tail_block.y
                            + tail_text.y
                            + f32::from(
                                tail_dec.bounds.origin.y + tail_dec.bounds.size.height * 0.5,
                            ),
                    );
                    view.press_comment(tail_click, window, true);
                    view.release_comment(tail_click, window, cx);
                    assert_eq!(focused.borrow().as_deref(), Some("tail-thread"));

                    // Verify binary search narrows every probed Y to at most 1 candidate and
                    // misses non-commented blocks.
                    let index = view
                        .comment_hooks
                        .hit_index
                        .as_ref()
                        .expect("rebuilt hit index");
                    assert_eq!(index.entries.len(), 3);
                    assert!(index.y_ordered);
                    for (block_id, expected_thread) in commented_ids {
                        let blk = layout.block(block_id).expect("commented block");
                        let text = blk.body.text.as_ref().expect("block text");
                        let dec = text
                            .layout
                            .decorations()
                            .iter()
                            .find(|d| matches!(d.kind, DecorationKind::Comment(_)))
                            .expect("comment decoration");
                        let wy = blk.y
                            + text.y
                            + f32::from(dec.bounds.origin.y + dec.bounds.size.height * 0.5);
                        assert_eq!(
                            view.comment_hooks
                                .hit_index
                                .as_ref()
                                .expect("index")
                                .candidates_for_y(wy)
                                .len(),
                            1,
                            "binary search should isolate single block for {block_id}"
                        );
                        let click = world_to_window(
                            view,
                            window,
                            blk.x
                                + text.x
                                + f32::from(dec.bounds.origin.x + dec.bounds.size.width * 0.5),
                            wy,
                        );
                        assert_eq!(
                            view.comment_hit(click, window).as_deref(),
                            Some(expected_thread)
                        );
                    }

                    for plain_id in [
                        "bulk-comment-p-1",
                        "bulk-comment-p-499",
                        "bulk-comment-p-998",
                    ] {
                        let blk = layout.block(plain_id).expect("plain block");
                        let click = world_to_window(
                            view,
                            window,
                            blk.x + 20.0,
                            blk.y + blk.body.height * 0.5,
                        );
                        assert_eq!(view.comment_hit(click, window), None);
                    }
                })
                .expect("window update");
        });
    }

    #[test]
    fn scroll_to_comment_opens_the_collapsed_list_above_its_anchor() {
        use blocksuite_playground_doc::schema::ListType;
        use y_octo::SessionValue;

        use crate::{PlaygroundOptions, tests::open};

        let session = open(960, 640, PlaygroundOptions::default());
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, _, cx| {
                    let note_id = note_id_of(view);
                    let page = view.page_mut().expect("page");
                    let toggle = BlockSpec::List {
                        list_type: ListType::Toggle,
                        text: "Folded".into(),
                        checked: false,
                        order: None,
                    };
                    page.add_block("fold", toggle, Some(&note_id), None, 10)
                        .expect("list");
                    let anchor = BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "anchored".into(),
                    };
                    page.add_block("fold-anchor", anchor, Some("fold"), None, 11)
                        .expect("anchor");
                    let mark = TextAttributes::from([(inline_comment_key("folded"), Any::True)]);
                    page.format_text("fold-anchor", "prop:text", 0, 8, mark, 12)
                        .expect("mark");
                    page.set_block_prop("fold", "prop:collapsed", SessionValue::Any(Any::True), 13)
                        .expect("collapse");
                    view.refresh_document();
                    cx.notify();
                })
                .expect("author")
        });
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, _, cx| {
                    let layout = view.flow_layout().expect("layout");
                    assert!(layout.block("fold-anchor").is_none());
                    assert!(!view.scroll_to_comment("missing", cx));
                    assert!(view.scroll_to_comment("folded", cx));
                    assert!(view.flow.local_expanded.contains("fold"));
                })
                .expect("scroll")
        });
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, _, _| {
                    let layout = view.flow_layout().expect("layout");
                    assert!(layout.block("fold-anchor").is_some());
                })
                .expect("shown")
        });
    }
}
