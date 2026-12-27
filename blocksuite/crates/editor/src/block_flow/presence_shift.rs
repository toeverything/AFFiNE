//! Pure mapping of remote collaborator UTF-16 selections onto a layout showing an active
//! local IME composition (`TextPreedit` or patched preedit snapshot).

use std::borrow::Cow;

use super::{RemotePoint, RemoteSelection};

/// Which boundary of a remote text range a document UTF-16 offset represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreeditRangeEdge {
    /// Collapsed caret or inclusive range start.
    /// An offset at an insertion point shifts past the inserted preedit text, matching
    /// browser composition semantics. An offset inside a replaced range clamps to the end
    /// of the preedit (start of the surviving suffix) so local preedit is not highlighted.
    Start,
    /// Exclusive end of a non-empty range.
    /// An offset at an insertion point stays before the inserted preedit so a remote
    /// selection ending right before the local caret does not swallow the preedit. An
    /// offset inside a replaced range clamps to `start_offset` (end of the surviving prefix).
    End,
}

/// Active local IME composition range in document UTF-16 coordinates, used to map remote
/// collaborator selections onto the layout's displayed text without mutating the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreeditPresenceShift<'a> {
    pub start_block_id: Cow<'a, str>,
    pub start_offset: usize,
    pub end_block_id: Cow<'a, str>,
    pub end_offset: usize,
    /// UTF-16 code-unit length of the displayed preedit text.
    pub preedit_utf16_len: usize,
    /// Blocks removed from the layout by a cross-block preedit (intermediate blocks and
    /// `end_block_id`). Empty for single-block compositions.
    pub hidden_blocks: Cow<'a, [String]>,
}

impl<'a> PreeditPresenceShift<'a> {
    /// Create a single-block preedit shift for `[start_offset..end_offset)` replaced by
    /// `preedit_utf16_len` UTF-16 code units.
    pub fn single_block(
        block_id: impl Into<Cow<'a, str>>,
        start_offset: usize,
        end_offset: usize,
        preedit_utf16_len: usize,
    ) -> Self {
        let block_id = block_id.into();
        Self {
            start_block_id: block_id.clone(),
            start_offset,
            end_block_id: block_id,
            end_offset,
            preedit_utf16_len,
            hidden_blocks: Cow::Borrowed(&[]),
        }
    }

    pub fn is_single_block(&self) -> bool {
        self.start_block_id == self.end_block_id
    }

    pub fn is_hidden(&self, block_id: &str) -> bool {
        !self.hidden_blocks.is_empty() && self.hidden_blocks.iter().any(|id| id == block_id)
    }

    /// Map a document UTF-16 coordinate `(block_id, doc_utf16_offset)` into the displayed
    /// layout's UTF-16 coordinate under this active preedit.
    pub fn map_point<'b>(
        &'b self,
        block_id: &'b str,
        doc_utf16_offset: usize,
        edge: PreeditRangeEdge,
    ) -> (&'b str, usize) {
        if self.is_single_block() {
            if block_id != self.start_block_id.as_ref() {
                return (block_id, doc_utf16_offset);
            }
            let (s_off, e_off) = if self.start_offset <= self.end_offset {
                (self.start_offset, self.end_offset)
            } else {
                (self.end_offset, self.start_offset)
            };
            let preedit_end = s_off.saturating_add(self.preedit_utf16_len);
            let mapped = if doc_utf16_offset < s_off {
                doc_utf16_offset
            } else if doc_utf16_offset > e_off {
                preedit_end.saturating_add(doc_utf16_offset - e_off)
            } else {
                match edge {
                    PreeditRangeEdge::Start => preedit_end,
                    PreeditRangeEdge::End => s_off,
                }
            };
            return (self.start_block_id.as_ref(), mapped);
        }

        let preedit_end = self.start_offset.saturating_add(self.preedit_utf16_len);
        if block_id == self.start_block_id.as_ref() {
            let mapped = if doc_utf16_offset < self.start_offset {
                doc_utf16_offset
            } else {
                match edge {
                    PreeditRangeEdge::Start => preedit_end,
                    PreeditRangeEdge::End => self.start_offset,
                }
            };
            return (self.start_block_id.as_ref(), mapped);
        }
        if block_id == self.end_block_id.as_ref() {
            let mapped = if doc_utf16_offset > self.end_offset {
                preedit_end.saturating_add(doc_utf16_offset - self.end_offset)
            } else {
                match edge {
                    PreeditRangeEdge::Start => preedit_end,
                    PreeditRangeEdge::End => self.start_offset,
                }
            };
            return (self.start_block_id.as_ref(), mapped);
        }
        if self.is_hidden(block_id) {
            let mapped = match edge {
                PreeditRangeEdge::Start => preedit_end,
                PreeditRangeEdge::End => self.start_offset,
            };
            return (self.start_block_id.as_ref(), mapped);
        }
        (block_id, doc_utf16_offset)
    }

    /// Map a remote text selection from document UTF-16 coordinates to the displayed
    /// layout's UTF-16 coordinates. Returns `Cow::Borrowed` without allocating when the
    /// selection does not touch any block affected by this preedit.
    pub fn map_selection<'b>(&self, selection: &'b RemoteSelection) -> Cow<'b, RemoteSelection> {
        let touches = |block_id: &str| {
            block_id == self.start_block_id.as_ref()
                || block_id == self.end_block_id.as_ref()
                || self.is_hidden(block_id)
        };
        let multi_to = selection
            .to
            .as_ref()
            .filter(|to| to.block_id != selection.from.block_id);
        let from_touched = touches(&selection.from.block_id);
        let to_touched = multi_to.is_some_and(|to| touches(&to.block_id));
        if !from_touched && !to_touched {
            return Cow::Borrowed(selection);
        }

        let Some(to) = multi_to else {
            let (mapped_block, start) = self.map_point(
                &selection.from.block_id,
                selection.from.index,
                PreeditRangeEdge::Start,
            );
            let length = if selection.from.length == 0 {
                0
            } else {
                let (_, end) = self.map_point(
                    &selection.from.block_id,
                    selection.from.index.saturating_add(selection.from.length),
                    PreeditRangeEdge::End,
                );
                end.saturating_sub(start)
            };
            return Cow::Owned(RemoteSelection {
                from: RemotePoint {
                    block_id: mapped_block.to_owned(),
                    index: start,
                    length,
                },
                to: None,
                reverse: selection.reverse,
            });
        };

        let (from_block, from_start) = self.map_point(
            &selection.from.block_id,
            selection.from.index,
            PreeditRangeEdge::Start,
        );
        let to_doc_end = to.index.saturating_add(to.length);
        let (to_block, to_end) = self.map_point(&to.block_id, to_doc_end, PreeditRangeEdge::End);
        if from_block == to_block {
            return Cow::Owned(RemoteSelection {
                from: RemotePoint {
                    block_id: from_block.to_owned(),
                    index: from_start,
                    length: to_end.saturating_sub(from_start),
                },
                to: None,
                reverse: selection.reverse,
            });
        }

        let mapped_from = if from_touched {
            let length = if self.is_single_block() {
                let (_, from_end) = self.map_point(
                    &selection.from.block_id,
                    selection.from.index.saturating_add(selection.from.length),
                    PreeditRangeEdge::Start,
                );
                from_end.saturating_sub(from_start)
            } else {
                usize::MAX
            };
            RemotePoint {
                block_id: from_block.to_owned(),
                index: from_start,
                length,
            }
        } else {
            selection.from.clone()
        };

        let mapped_to = if to_touched {
            let to_start = if to.index == 0 || !self.is_single_block() {
                0
            } else {
                self.map_point(&to.block_id, to.index, PreeditRangeEdge::Start)
                    .1
            };
            RemotePoint {
                block_id: to_block.to_owned(),
                index: to_start,
                length: to_end.saturating_sub(to_start),
            }
        } else {
            to.clone()
        };

        Cow::Owned(RemoteSelection {
            from: mapped_from,
            to: Some(mapped_to),
            reverse: selection.reverse,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        borrow::Cow,
        collections::{BTreeMap, HashMap},
    };

    use blocksuite_playground_doc::{
        read::{BlockContent, BlockNode, PageSnapshot, RichText},
        schema::ParagraphType,
    };
    use ui::{AppContext as _, Application, HeadlessPlatform, Window, WindowOptions};
    use y_octo::{TextDeltaOp, TextInsert};

    use super::*;
    use crate::{
        block_flow::{
            BlockFlow, FlowInput, FlowLayout, FormFactor, RemotePresence, TextPreedit,
            layout::tests::large_page,
        },
        theme::{PlaygroundTheme, register_bundled_fonts},
    };

    fn layout_with_preedit(
        page: &PageSnapshot,
        window: &Window,
        preedit: Option<&TextPreedit>,
    ) -> FlowLayout {
        BlockFlow::new().layout_with_title_slot(
            &FlowInput {
                typography: None,
                snapshot: page,
                width: 450.0,
                theme: PlaygroundTheme::Light,
                page_titles: &BTreeMap::new(),
                images: &HashMap::new(),
                pdf_previews: None,
                doc_directory: None,
                equation_draft: None,
                env_rev: 0,
                direction: ui::Direction::Ltr,
                locale: ui_i18n::Locale::En,
                form_factor: FormFactor::Desktop,
                default_code_line_numbers: None,
                utc_offset_minutes: 0,
                utc_offset_at: None,
            },
            window,
            None,
            None,
            true,
            preedit,
        )
    }

    fn point(block_id: &str, index: usize, length: usize) -> RemotePoint {
        RemotePoint {
            block_id: block_id.into(),
            index,
            length,
        }
    }

    fn single_sel(block_id: &str, index: usize, length: usize, reverse: bool) -> RemoteSelection {
        RemoteSelection {
            from: point(block_id, index, length),
            to: None,
            reverse,
        }
    }

    fn multi_sel(
        from: (&str, usize, usize),
        to: (&str, usize, usize),
        reverse: bool,
    ) -> RemoteSelection {
        RemoteSelection {
            from: point(from.0, from.1, from.2),
            to: Some(point(to.0, to.1, to.2)),
            reverse,
        }
    }

    #[test]
    fn single_block_preedit_maps_remote_selections_and_carets() {
        let cases = [
            // (name, preedit_start, preedit_end, preedit_text, remote_sel, expected_sel)
            (
                "insert_before_remote_selection",
                5,
                5,
                "nihao",
                single_sel("p1", 15, 15, false),
                single_sel("p1", 20, 15, false),
            ),
            (
                "insert_at_remote_selection_start_riir_600",
                15,
                15,
                "nihao",
                single_sel("p1", 15, 15, false),
                single_sel("p1", 20, 15, false),
            ),
            (
                "insert_at_remote_selection_start_reversed",
                15,
                15,
                "nihao",
                single_sel("p1", 15, 15, true),
                single_sel("p1", 20, 15, true),
            ),
            (
                "insert_inside_remote_selection",
                20,
                20,
                "nihao",
                single_sel("p1", 15, 15, false),
                single_sel("p1", 15, 20, false),
            ),
            (
                "insert_at_remote_selection_end_does_not_swallow_preedit",
                30,
                30,
                "nihao",
                single_sel("p1", 15, 15, false),
                single_sel("p1", 15, 15, false),
            ),
            (
                "insert_after_remote_selection",
                35,
                35,
                "nihao",
                single_sel("p1", 15, 15, false),
                single_sel("p1", 15, 15, false),
            ),
            (
                "collapsed_caret_before_insert",
                15,
                15,
                "nihao",
                single_sel("p1", 10, 0, false),
                single_sel("p1", 10, 0, false),
            ),
            (
                "collapsed_caret_at_insert_shifts_past_preedit",
                15,
                15,
                "nihao",
                single_sel("p1", 15, 0, false),
                single_sel("p1", 20, 0, false),
            ),
            (
                "collapsed_caret_after_insert",
                15,
                15,
                "nihao",
                single_sel("p1", 20, 0, false),
                single_sel("p1", 25, 0, false),
            ),
            (
                "replace_shorter_remote_before",
                10,
                20,
                "hi",
                single_sel("p1", 0, 10, false),
                single_sel("p1", 0, 10, false),
            ),
            (
                "replace_shorter_remote_ends_inside_clamps_to_start",
                10,
                20,
                "hi",
                single_sel("p1", 0, 15, false),
                single_sel("p1", 0, 10, false),
            ),
            (
                "replace_shorter_remote_entirely_inside_collapses_after_preedit",
                10,
                20,
                "hi",
                single_sel("p1", 12, 6, false),
                single_sel("p1", 12, 0, false),
            ),
            (
                "replace_shorter_remote_starts_inside_clamps_to_preedit_end",
                10,
                20,
                "hi",
                single_sel("p1", 15, 10, false),
                single_sel("p1", 12, 5, false),
            ),
            (
                "replace_shorter_remote_wraps_replacement",
                10,
                20,
                "hi",
                single_sel("p1", 5, 20, false),
                single_sel("p1", 5, 12, false),
            ),
            (
                "replace_shorter_remote_after_replacement",
                10,
                20,
                "hi",
                single_sel("p1", 20, 5, false),
                single_sel("p1", 12, 5, false),
            ),
            (
                "replace_with_cjk_and_surrogate_pair_emoji_uses_utf16_units",
                10,
                12,
                "你好😀", // 2 + 2 = 4 UTF-16 code units (10 UTF-8 bytes, 3 Rust chars)
                single_sel("p1", 12, 8, false),
                single_sel("p1", 14, 8, false),
            ),
            (
                "replace_collapsed_caret_inside_clamps_to_preedit_end",
                10,
                20,
                "你好😀",
                single_sel("p1", 15, 0, false),
                single_sel("p1", 14, 0, false),
            ),
        ];

        for (name, s_off, e_off, text, remote, expected) in cases {
            let shift =
                PreeditPresenceShift::single_block("p1", s_off, e_off, text.encode_utf16().count());
            let mapped = shift.map_selection(&remote);
            assert_eq!(mapped.as_ref(), &expected, "{name}");
        }

        // Untouched block borrows without allocation.
        let shift = PreeditPresenceShift::single_block("p1", 0, 0, 5);
        let untouched = single_sel("p2", 3, 4, false);
        assert!(matches!(shift.map_selection(&untouched), Cow::Borrowed(_)));
    }

    #[test]
    fn cross_block_preedit_maps_hidden_and_tail_remote_selections() {
        let hidden = vec!["p2".to_string(), "p3".to_string()];
        // Replaces p1[6..] + p2 + p3[..4] with "你好😀" (4 UTF-16 units); preedit_end = 10.
        let shift = PreeditPresenceShift {
            start_block_id: Cow::Borrowed("p1"),
            start_offset: 6,
            end_block_id: Cow::Borrowed("p3"),
            end_offset: 4,
            preedit_utf16_len: "你好😀".encode_utf16().count(),
            hidden_blocks: Cow::Borrowed(&hidden),
        };

        let cases = [
            (
                "untouched_before_block",
                single_sel("p0", 1, 3, false),
                single_sel("p0", 1, 3, false),
            ),
            (
                "start_block_before_split",
                single_sel("p1", 1, 4, false),
                single_sel("p1", 1, 4, false),
            ),
            (
                "start_block_crossing_split_trims_to_prefix",
                single_sel("p1", 2, 8, false),
                single_sel("p1", 2, 4, false),
            ),
            (
                "hidden_middle_block_collapses_into_start_block",
                single_sel("p2", 1, 5, false),
                single_sel("p1", 10, 0, false),
            ),
            (
                "end_block_tail_shifts_into_start_block",
                single_sel("p3", 4, 6, false),
                single_sel("p1", 10, 6, false),
            ),
            (
                "end_block_crossing_split_keeps_surviving_tail",
                single_sel("p3", 1, 9, true),
                single_sel("p1", 10, 6, true),
            ),
            (
                "multi_block_start_to_end_collapses_into_single_block",
                multi_sel(("p1", 2, 9), ("p3", 0, 7), false),
                single_sel("p1", 2, 11, false),
            ),
            (
                "multi_block_start_to_end_reversed_preserves_reverse_flag",
                multi_sel(("p1", 2, 9), ("p3", 0, 7), true),
                single_sel("p1", 2, 11, true),
            ),
            (
                "multi_block_before_to_end_block_tail",
                multi_sel(("p0", 2, 5), ("p3", 0, 7), false),
                multi_sel(("p0", 2, 5), ("p1", 0, 13), false),
            ),
            (
                "multi_block_before_to_hidden_middle_clamps_to_start_offset",
                multi_sel(("p0", 2, 5), ("p2", 0, 3), false),
                multi_sel(("p0", 2, 5), ("p1", 0, 6), false),
            ),
            (
                "multi_block_hidden_middle_to_after_block",
                multi_sel(("p2", 2, 5), ("p4", 0, 4), false),
                multi_sel(("p1", 10, usize::MAX), ("p4", 0, 4), false),
            ),
            (
                "multi_block_wrapping_entire_cross_block_preedit",
                multi_sel(("p0", 1, 4), ("p4", 0, 3), false),
                multi_sel(("p0", 1, 4), ("p4", 0, 3), false),
            ),
        ];

        for (name, remote, expected) in cases {
            let mapped = shift.map_selection(&remote);
            assert_eq!(mapped.as_ref(), &expected, "{name}");
        }
    }

    #[test]
    fn presence_marks_geometry_matches_shifted_utf16_preedit_and_cross_block_layout() {
        let rich = |text: &str| RichText {
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(text.into()),
                format: None,
            }],
            plain: text.into(),
        };
        let para = |id: &str, text: &str| BlockNode {
            id: id.into(),
            flavour: "affine:paragraph".into(),
            version: Some(1),
            content: BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: rich(text),
                collapsed: false,
                text_align: None,
            },
            props: Default::default(),
            children: vec![],
        };
        let mut page = large_page();
        page.root.as_mut().unwrap().children[0].children = vec![
            para("p1", "This page is a y-octo document."),
            para("p2", "Middle paragraph"),
            para("p3", "Tail suffix here"),
        ];

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                .unwrap();
            handle
                .update(cx, |_, window, _| {
                    let palette = PlaygroundTheme::Light.palette();

                    // 1. Single-block CJK + emoji preedit at Ada's selection start (offset 15).
                    let preedit_text = "你好😀";
                    let composed = format!("This page is a {preedit_text}y-octo document.");
                    let preedit = TextPreedit {
                        block_id: "p1".into(),
                        text: rich(&composed),
                        hidden_blocks: vec![],
                    };
                    let layout = layout_with_preedit(&page, window, Some(&preedit));
                    let shift = PreeditPresenceShift::single_block(
                        "p1",
                        15,
                        15,
                        preedit_text.encode_utf16().count(),
                    );
                    let ada = RemotePresence {
                        client_id: 2,
                        name: "Ada".into(),
                        color: palette.brand,
                        selection: Some(single_sel("p1", 15, "y-octo document".len(), false)),
                        blocks: vec![],
                    };
                    let shifted_marks = layout.presence_marks(
                        std::slice::from_ref(&ada),
                        Some(&shift),
                        &palette,
                        window,
                    );
                    let direct_ada = RemotePresence {
                        selection: Some(single_sel(
                            "p1",
                            15 + preedit_text.encode_utf16().count(),
                            "y-octo document".len(),
                            false,
                        )),
                        ..ada.clone()
                    };
                    let expected_marks = layout.presence_marks(
                        std::slice::from_ref(&direct_ada),
                        None,
                        &palette,
                        window,
                    );
                    assert_eq!(shifted_marks.len(), 1);
                    assert_eq!(shifted_marks[0].highlights, expected_marks[0].highlights);

                    // 2. Cross-block preedit hiding p2 and p3; Ada's selection in p3's surviving
                    // tail ("suffix") maps into p1 instead of disappearing.
                    let cross_preedit = TextPreedit {
                        block_id: "p1".into(),
                        text: rich("This nihao suffix here"),
                        hidden_blocks: vec!["p2".into(), "p3".into()],
                    };
                    let cross_layout = layout_with_preedit(&page, window, Some(&cross_preedit));
                    assert!(cross_layout.block("p3").is_none());
                    let cross_shift = PreeditPresenceShift {
                        start_block_id: Cow::Borrowed("p1"),
                        start_offset: 5,
                        end_block_id: Cow::Borrowed("p3"),
                        end_offset: 4,
                        preedit_utf16_len: 5,
                        hidden_blocks: Cow::Borrowed(&cross_preedit.hidden_blocks),
                    };
                    let tail_peer = RemotePresence {
                        client_id: 3,
                        name: "Lin".into(),
                        color: palette.brand,
                        selection: Some(single_sel("p3", 5, 6, false)),
                        blocks: vec![],
                    };
                    let cross_marks = cross_layout.presence_marks(
                        std::slice::from_ref(&tail_peer),
                        Some(&cross_shift),
                        &palette,
                        window,
                    );
                    let direct_tail = RemotePresence {
                        selection: Some(single_sel("p1", 11, 6, false)),
                        ..tail_peer
                    };
                    let expected_cross = cross_layout.presence_marks(
                        std::slice::from_ref(&direct_tail),
                        None,
                        &palette,
                        window,
                    );
                    assert_eq!(cross_marks.len(), 1);
                    assert_eq!(cross_marks[0].highlights, expected_cross[0].highlights);
                })
                .unwrap();
        });
    }

    #[test]
    fn reversed_cross_block_preedit_shifts_survivor_caret_and_restores_on_cancel() {
        let rich = |text: &str| RichText {
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(text.into()),
                format: None,
            }],
            plain: text.into(),
        };
        let para = |id: &str, text: &str| BlockNode {
            id: id.into(),
            flavour: "affine:paragraph".into(),
            version: Some(1),
            content: BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: rich(text),
                collapsed: false,
                text_align: None,
            },
            props: Default::default(),
            children: vec![],
        };
        let mut page = large_page();
        page.root.as_mut().unwrap().children[0].children = vec![
            para("p0", "Lead paragraph text"),
            para("p1", "Start survivor line"),
            para("p2", "Middle hidden line"),
            para("p3", "Tail suffix stays"),
        ];

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                .unwrap();
            handle
                .update(cx, |_, window, _| {
                    let palette = PlaygroundTheme::Light.palette();
                    let base_layout = layout_with_preedit(&page, window, None);

                    // Local reversed cross-block Page selection (p3@4 -> p1@6), normalized to
                    // start=(p1, 6) .. end=(p3, 4), replaced by "你好" (2 UTF-16 code units).
                    let preedit_text = "你好";
                    let cross_preedit = TextPreedit {
                        block_id: "p1".into(),
                        text: rich(&format!("Start {preedit_text} suffix stays")),
                        hidden_blocks: vec!["p2".into(), "p3".into()],
                    };
                    let cross_layout = layout_with_preedit(&page, window, Some(&cross_preedit));
                    let cross_shift = PreeditPresenceShift {
                        start_block_id: Cow::Borrowed("p1"),
                        start_offset: 6,
                        end_block_id: Cow::Borrowed("p3"),
                        end_offset: 4,
                        preedit_utf16_len: preedit_text.encode_utf16().count(),
                        hidden_blocks: Cow::Borrowed(&cross_preedit.hidden_blocks),
                    };

                    // (name, doc_selection, expected_shifted_selection_on_cross_layout, expect_caret_moved)
                    let cases = [
                        (
                            "survivor_caret_before_preedit_stays_in_place",
                            single_sel("p1", 3, 0, false),
                            single_sel("p1", 3, 0, false),
                            false,
                        ),
                        (
                            "survivor_caret_at_preedit_start_shifts_past_preedit",
                            single_sel("p1", 6, 0, false),
                            single_sel("p1", 8, 0, false),
                            true,
                        ),
                        (
                            "survivor_caret_in_replaced_suffix_clamps_to_preedit_end",
                            single_sel("p1", 12, 0, false),
                            single_sel("p1", 8, 0, false),
                            true,
                        ),
                        (
                            "end_block_tail_caret_shifts_into_survivor_block",
                            single_sel("p3", 5, 0, false),
                            single_sel("p1", 9, 0, false),
                            true,
                        ),
                        (
                            "reversed_cross_block_selection_from_p1_to_p3_tail",
                            multi_sel(("p1", 2, 17), ("p3", 0, 11), true),
                            single_sel("p1", 2, 13, true),
                            false,
                        ),
                        (
                            "reversed_cross_block_selection_from_p1_at_start_shifts_caret",
                            multi_sel(("p1", 6, 13), ("p3", 0, 11), true),
                            single_sel("p1", 8, 7, true),
                            true,
                        ),
                        (
                            "reversed_cross_block_selection_from_p0_to_p3_tail",
                            multi_sel(("p0", 5, 14), ("p3", 0, 11), true),
                            multi_sel(("p0", 5, 14), ("p1", 0, 15), true),
                            false,
                        ),
                    ];

                    for (idx, (name, doc_sel, expected_sel, expect_caret_moved)) in
                        cases.into_iter().enumerate()
                    {
                        assert_eq!(
                            cross_shift.map_selection(&doc_sel).as_ref(),
                            &expected_sel,
                            "{name}: shifted selection coordinates"
                        );
                        let peer = RemotePresence {
                            client_id: (idx + 10) as u64,
                            name: format!("Peer{idx}"),
                            color: palette.brand,
                            selection: Some(doc_sel),
                            blocks: vec![],
                        };
                        let before_marks = base_layout.presence_marks(
                            std::slice::from_ref(&peer),
                            None,
                            &palette,
                            window,
                        );
                        assert_eq!(before_marks.len(), 1, "{name}: before count");
                        assert!(
                            before_marks[0].caret_location().is_some(),
                            "{name}: before caret must exist"
                        );
                        let during_marks = cross_layout.presence_marks(
                            std::slice::from_ref(&peer),
                            Some(&cross_shift),
                            &palette,
                            window,
                        );
                        let direct_peer = RemotePresence {
                            selection: Some(expected_sel),
                            ..peer.clone()
                        };
                        let expected_during = cross_layout.presence_marks(
                            std::slice::from_ref(&direct_peer),
                            None,
                            &palette,
                            window,
                        );
                        assert_eq!(during_marks.len(), 1, "{name}: during count");
                        assert_eq!(
                            during_marks[0].highlights, expected_during[0].highlights,
                            "{name}: during highlights"
                        );
                        assert_eq!(
                            during_marks[0].caret_location(),
                            expected_during[0].caret_location(),
                            "{name}: during caret location"
                        );
                        if expect_caret_moved {
                            assert_ne!(
                                during_marks[0].caret_location(),
                                before_marks[0].caret_location(),
                                "{name}: caret must move during preedit"
                            );
                        } else {
                            assert_eq!(
                                during_marks[0].caret_location(),
                                before_marks[0].caret_location(),
                                "{name}: caret before preedit must stay fixed"
                            );
                        }

                        // Cancel restores the base layout with no preedit shift, returning
                        // highlights and carets to their exact original positions.
                        let after_cancel_marks = base_layout.presence_marks(
                            std::slice::from_ref(&peer),
                            None,
                            &palette,
                            window,
                        );
                        assert_eq!(
                            after_cancel_marks.len(),
                            before_marks.len(),
                            "{name}: cancel count"
                        );
                        assert_eq!(
                            after_cancel_marks[0].highlights, before_marks[0].highlights,
                            "{name}: cancel highlights"
                        );
                        assert_eq!(
                            after_cancel_marks[0].caret_location(),
                            before_marks[0].caret_location(),
                            "{name}: cancel caret location"
                        );
                    }
                })
                .unwrap();
        });
    }
}
