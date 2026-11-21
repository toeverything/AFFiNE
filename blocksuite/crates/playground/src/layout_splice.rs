//! One-shot structural splice hints for Page-mode [`FlowLayout`] updates.

use std::{collections::BTreeSet, rc::Rc};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot};
use ui::Window;

use crate::{
    PlaygroundView,
    block_flow::{FlowInput, FlowLayout, FlowStructuralSplice, TextPreedit},
    layout_cache::LayoutKey,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FlowSpliceOp {
    Split {
        edited_id: String,
        new_id: String,
    },
    Merge {
        target_id: String,
        removed_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlowSpliceHint {
    pub(crate) epoch: u64,
    pub(crate) old_doc_rev: u64,
    pub(crate) new_doc_rev: u64,
    pub(crate) parent_id: String,
    pub(crate) slot: usize,
    pub(crate) op: FlowSpliceOp,
}

impl FlowSpliceHint {
    pub(crate) fn as_flow_splice(&self) -> FlowStructuralSplice<'_> {
        match &self.op {
            FlowSpliceOp::Split { edited_id, new_id } => FlowStructuralSplice::Split {
                parent_id: &self.parent_id,
                slot: self.slot,
                edited_id,
                new_id,
            },
            FlowSpliceOp::Merge {
                target_id,
                removed_id,
            } => FlowStructuralSplice::Merge {
                parent_id: &self.parent_id,
                slot: self.slot,
                target_id,
                removed_id,
            },
        }
    }
}

/// Report whether `node` is an unfolded leaf block eligible for a structural splice hint.
pub(crate) fn is_unfolded_leaf_node(node: &BlockNode, local_collapsed: &BTreeSet<String>) -> bool {
    if !node.children.is_empty() || local_collapsed.contains(&node.id) {
        return false;
    }
    !matches!(
        node.content,
        BlockContent::Paragraph {
            collapsed: true,
            ..
        } | BlockContent::List {
            collapsed: true,
            ..
        }
    )
}

/// Locate a direct child `block_id` of a top-level Page-visible `affine:note`.
pub(crate) fn top_level_note_slot(
    snapshot: &PageSnapshot,
    block_id: &str,
) -> Option<(String, usize)> {
    let root = snapshot.root.as_ref()?;
    for child in &root.children {
        if child.is_edgeless_only()
            || !matches!(child.content, BlockContent::Note { hidden: false, .. })
        {
            continue;
        }
        if let Some(slot) = child.children.iter().position(|n| n.id == block_id) {
            return Some((child.id.clone(), slot));
        }
    }
    None
}

impl LayoutKey {
    pub(crate) fn same_except_doc_rev(&self, other: &Self) -> bool {
        self.draft_hash == other.draft_hash
            && self.db_revision == other.db_revision
            && self.table_focus_hash == other.table_focus_hash
            && self.images_rev == other.images_rev
            && self.members_key == other.members_key
            && self.slots == other.slots
            && self.environment == other.environment
    }
}

impl PlaygroundView {
    /// Arm a one-shot structural splice hint right after a committed Split or Merge.
    pub(crate) fn arm_flow_splice_hint(
        &mut self,
        old_epoch: u64,
        old_doc_rev: u64,
        had_dirty_text: bool,
        candidate: Option<(String, usize, FlowSpliceOp)>,
    ) {
        if had_dirty_text
            || self.doc_epoch != old_epoch
            || self.doc_rev != old_doc_rev.saturating_add(1)
        {
            self.pending_flow_splice = None;
            return;
        }
        self.pending_flow_splice = candidate.map(|(parent_id, slot, op)| FlowSpliceHint {
            epoch: old_epoch,
            old_doc_rev,
            new_doc_rev: self.doc_rev,
            parent_id,
            slot,
            op,
        });
    }
}

/// Try to reuse `previous` via single-block in-place relayout or one-shot structural splice.
/// Returns `Some(layout)` on success, or `None` after adding any laid-out body count to `refused`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_reuse_or_splice_layout(
    flow: &mut crate::block_flow::BlockFlow,
    doc_epoch: u64,
    dirty: Option<&BTreeSet<String>>,
    splice_hint: Option<FlowSpliceHint>,
    previous: Option<(LayoutKey, Rc<FlowLayout>)>,
    key: &LayoutKey,
    flow_input: &FlowInput<'_>,
    window: &Window,
    text_preedit: Option<&TextPreedit>,
    has_preedit: bool,
    extra_dirty: bool,
    refused: &mut usize,
) -> Option<Rc<FlowLayout>> {
    match (dirty, splice_hint, previous) {
        (None, Some(hint), Some((old_key, previous_layout))) => {
            if has_preedit
                || extra_dirty
                || doc_epoch != hint.epoch
                || old_key.doc_rev != hint.old_doc_rev
                || key.doc_rev != hint.new_doc_rev
                || !old_key.same_except_doc_rev(key)
            {
                return None;
            }
            match flow.relayout_structural_splice(
                previous_layout,
                flow_input,
                window,
                hint.as_flow_splice(),
                key.environment.phone_calendar_can_add,
                text_preedit,
            ) {
                Ok(layout) => Some(layout),
                Err((_, laid_out)) => {
                    *refused += laid_out;
                    None
                }
            }
        }
        (Some(set), _, Some((_, previous_layout))) => {
            if let Ok(mut layout) = Rc::try_unwrap(previous_layout) {
                match flow.relayout_in_place(
                    &mut layout,
                    flow_input,
                    window,
                    set,
                    key.environment.phone_calendar_can_add,
                    text_preedit,
                ) {
                    Ok(()) => return Some(Rc::new(layout)),
                    Err(laid_out) => *refused += laid_out,
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::{BlockSpec, ListType, ParagraphType};
    use ui::{AppContext as _, Application, HeadlessPlatform, WindowOptions, div, prelude::*, px};

    use crate::{
        DocState, HOME_PAGE_ID, PageSlot, PlaygroundView,
        editor_session::{DocPoint, DocumentSelection},
    };

    fn seeded_page(count: usize) -> DocState {
        let mut state = DocState::new("splice-e2e", 99).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Splice Test", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Splice Test".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        for i in 0..count {
            page.add_block(
                &format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("paragraph {i} body text"),
                },
                Some("note"),
                None,
                (i + 3) as u64,
            )
            .unwrap();
        }
        page.add_block(
            "h1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H1,
                text: "Heading".into(),
            },
            Some("note"),
            None,
            (count + 10) as u64,
        )
        .unwrap();
        page.add_block(
            "num0",
            BlockSpec::List {
                list_type: ListType::Numbered,
                checked: false,
                text: "numbered".into(),
                order: Some(1),
            },
            Some("note"),
            None,
            (count + 11) as u64,
        )
        .unwrap();
        page.add_block(
            "urlp",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "https://example.com".into(),
            },
            Some("note"),
            None,
            (count + 12) as u64,
        )
        .unwrap();
        page.add_block(
            "tail",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "final paragraph".into(),
            },
            Some("note"),
            None,
            (count + 13) as u64,
        )
        .unwrap();
        state
    }

    #[test]
    fn enter_and_backspace_splice_hit_fast_path_and_fall_back_on_guards() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_document(seeded_page(80), cx);
                let width = view
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_width;
                let _ = view.ensure_layout(width, w).unwrap();

                // 1. Hot Enter in middle paragraph -> structural splice fast path (<= 2 blocks laid out).
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p40", 9)));
                view.edit_key("enter", false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_some());
                let spliced = view.ensure_layout(width, w).unwrap();
                assert!(view.pending_flow_splice.is_none());
                assert!(
                    spliced.stats.laid_out <= 2,
                    "expected structural splice <= 2 laid_out, got {}",
                    spliced.stats.laid_out
                );
                let new_id = view
                    .editor
                    .selection
                    .as_ref()
                    .unwrap()
                    .focus
                    .block_id
                    .clone();
                // Drop the external strong Rc so Backspace exercises the exclusive Rc::try_unwrap fast path.
                drop(spliced);

                // 2. Hot Backspace at start of newly split block -> merge splice fast path (<= 1 block).
                view.edit_key("backspace", false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_some());
                let merged = view.ensure_layout(width, w).unwrap();
                assert!(
                    merged.stats.laid_out <= 1,
                    "expected merge splice <= 1 laid_out, got {}",
                    merged.stats.laid_out
                );
                assert!(merged.block(&new_id).is_none());

                // 2b. Shared strong Rc holder (e.g. PageFind) forces fail-closed fallback without panicking.
                let _shared_holder = merged;
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p40", 9)));
                view.edit_key("enter", false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_some());
                let shared_fallback = view.ensure_layout(width, w).unwrap();
                assert!(view.pending_flow_splice.is_none());
                assert_eq!(
                    shared_fallback.stats.laid_out + shared_fallback.stats.reused,
                    shared_fallback.blocks.len()
                );
                drop(_shared_holder);
                drop(shared_fallback);
                view.edit_key("backspace", false, w, cx).unwrap();
                let _ = view.ensure_layout(width, w).unwrap();

                // 3. Bare URL Enter -> must NOT arm splice hint.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("urlp", 19)));
                view.edit_key("enter", false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_none());
                let _ = view.ensure_layout(width, w).unwrap();

                // 4. Two consecutive unlaid-out Enters -> second invalidates hint and falls back cleanly.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p10", 5)));
                view.edit_key("enter", false, w, cx).unwrap();
                view.edit_key("enter", false, w, cx).unwrap();
                let fallback = view.ensure_layout(width, w).unwrap();
                assert!(fallback.blocks.len() > 80);

                // 5. Undo clears hint and lays out cleanly.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p20", 5)));
                view.edit_key("enter", false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_some());
                view.history(false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_none());
                let _ = view.ensure_layout(width, w).unwrap();

                // 6. Heading Enter & Numbered list Enter fall back cleanly.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("h1", 3)));
                view.edit_key("enter", false, w, cx).unwrap();
                let _ = view.ensure_layout(width, w).unwrap();

                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("num0", 4)));
                view.edit_key("enter", false, w, cx).unwrap();
                let _ = view.ensure_layout(width, w).unwrap();

                // 7. Page slots + Enter/Backspace at tail keeps zero drift.
                let slot = PageSlot::new(40.0, 1, |_, _| {
                    div().h(px(40.0)).w_full().into_any_element()
                });
                let footer = PageSlot::new(32.0, 2, |_, _| {
                    div().h(px(32.0)).w_full().into_any_element()
                });
                view.set_page_slots(Some(slot), None);
                view.set_page_footer_slot(Some(footer));
                let before_tail = view.ensure_layout(width, w).unwrap();
                let before_h = before_tail.height;
                drop(before_tail);
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("tail", 5)));
                view.edit_key("enter", false, w, cx).unwrap();
                let after_split = view.ensure_layout(width, w).unwrap();
                assert!(after_split.stats.laid_out <= 2);
                assert!(after_split.height > before_h);
                drop(after_split);
                view.edit_key("backspace", false, w, cx).unwrap();
                let after_merge = view.ensure_layout(width, w).unwrap();
                assert!(after_merge.stats.laid_out <= 1);
                assert_eq!(after_merge.height, before_h);
            })
            .unwrap();
        });
    }

    #[test]
    fn backspace_merge_lifting_indented_child_reflows_to_top_level_width() {
        let mut state = DocState::new("splice-lift-child", 101).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Lift Child", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Lift Child".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "a",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "alpha".into(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "b",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "beta".into(),
            },
            Some("note"),
            None,
            4,
        )
        .unwrap();
        // Long text near wrap boundary so width `W - 24` vs `W` changes line wrapping and height.
        page.add_block(
            "c",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "word ".repeat(36),
            },
            Some("b"),
            None,
            5,
        )
        .unwrap();

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_document(state, cx);
                let width = view
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_width;
                let before = view.ensure_layout(width, w).unwrap();
                let c_before = before.block("c").unwrap();
                assert!(c_before.x > 0.0, "c must start indented under b");
                assert!(c_before.args.width < width);
                drop(before);

                // Exclusive hot layout: press Backspace at start of B to merge B into A and lift C.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("b", 0)));
                view.edit_key("backspace", false, w, cx).unwrap();
                assert!(
                    view.pending_flow_splice.is_none(),
                    "merging a parent with children must not arm splice hint"
                );
                let got = view.ensure_layout(width, w).unwrap();
                let c_got = got.block("c").unwrap();
                assert_eq!(c_got.x, 0.0);
                assert_eq!(c_got.args.list_depth, 0);
                assert_eq!(c_got.args.width, width);

                // Compare against a fresh full BlockFlow::layout() pass.
                let snapshot = view.snapshot.clone().unwrap();
                let mut fresh_flow = crate::block_flow::BlockFlow::new();
                let offset_at = view.utc_offset_resolver();
                let doc_dir = view
                    .custom_doc_directory
                    .as_deref()
                    .unwrap_or(&view.default_doc_directory);
                let (_, utc_offset_minutes) = view.local_calendar_clock();
                let fresh_input = crate::block_flow::FlowInput {
                    typography: Some(view.editor_typography.clone()),
                    snapshot: &snapshot,
                    width,
                    theme: view.theme,
                    page_titles: &view.page_titles,
                    images: &view.images,
                    pdf_previews: Some(&view.pdf_previews),
                    doc_directory: Some(doc_dir),
                    equation_draft: None,
                    env_rev: view.env_rev,
                    direction: w.layout_direction(),
                    locale: view.locale,
                    form_factor: view.form_factor,
                    default_code_line_numbers: view.default_code_line_numbers,
                    utc_offset_minutes,
                    utc_offset_at: Some(&offset_at),
                };
                let want =
                    fresh_flow.layout_with_title_slot(&fresh_input, w, None, None, false, None);
                let c_want = want.block("c").unwrap();
                assert_eq!(got.height, want.height);
                assert_eq!(c_got.rect(), c_want.rect());
                assert_eq!(c_got.args, c_want.args);
                let len = c_got.body.plain.encode_utf16().count() as u64;
                for off in [0, len / 2, len] {
                    let caret = crate::rich_text::CaretPosition {
                        utf16_offset: off,
                        affinity: crate::rich_text::WrapAffinity::Downstream,
                    };
                    assert_eq!(c_got.caret_rect(caret), c_want.caret_rect(caret));
                }
                let r = c_got.rect();
                assert_eq!(
                    got.hit_document(r.x + 8.0, r.y + 8.0),
                    want.hit_document(r.x + 8.0, r.y + 8.0)
                );
            })
            .unwrap();
        });
    }
}

pub(crate) fn refine_dirty_blocks(
    dirty_text: Option<std::collections::BTreeSet<String>>,
    can_reuse: bool,
    old: Option<&crate::layout_cache::LayoutKey>,
    key: &crate::layout_cache::LayoutKey,
    equation_draft: Option<&crate::block_flow::EquationDraft>,
    flow: &crate::block_flow::BlockFlow,
) -> Option<std::collections::BTreeSet<String>> {
    let mut dirty = dirty_text.filter(|_| can_reuse);
    if can_reuse
        && old.is_some_and(|o| o.members_key != key.members_key)
        && (dirty.is_some()
            || old.is_some_and(|o| o.doc_rev == key.doc_rev && o.draft_hash == key.draft_hash))
    {
        dirty
            .get_or_insert_with(std::collections::BTreeSet::new)
            .extend(flow.mention_block_ids().map(str::to_string));
    }
    if old.is_some_and(|old| old.draft_hash != key.draft_hash) {
        // Changed equation draft marks only its block dirty; closed editor lays out all blocks.
        dirty = dirty.zip(equation_draft).map(|(mut set, draft)| {
            let (crate::block_flow::EquationDraft::Block { block_id, .. }
            | crate::block_flow::EquationDraft::Inline { block_id, .. }) = draft;
            set.insert(block_id.clone());
            set
        });
    }
    dirty
}
