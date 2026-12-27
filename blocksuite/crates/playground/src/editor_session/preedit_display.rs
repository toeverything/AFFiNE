//! What a Page composition shows: the preedit in one leaf block ([`TextPreedit`]) or a
//! patched copy of the page, and which blocks a layout pass marks when that changes.

use std::{borrow::Cow, sync::Arc};

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot, RichText},
    session::split_delta,
};
use y_octo::{TextDeltaOp, TextInsert};

use super::composition::clone_inline_preedit_snapshot;
use super::*;
use crate::PlaygroundMode;
use crate::block_flow::{PreeditPresenceShift, TextPreedit};

/// What the last Page layout pass showed of the composition.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum ShownPreedit {
    #[default]
    None,
    /// The preedit in one block, through [`crate::block_flow::TextPreedit`].
    Block(String),
    /// A cross-block preedit in `block_id` with `hidden` sibling blocks suppressed.
    Range {
        block_id: String,
        hidden: Vec<String>,
    },
    /// A patched copy of the page.
    Page,
}

impl ShownPreedit {
    /// Moves `shown` from `before` to `after` and marks in `dirty` the blocks that showed and
    /// that will show the preedit, so a pass over the changed blocks lays them out. A patched
    /// page copy before or after, or any structural transition into or out of a range preedit,
    /// clears `dirty`.
    pub(crate) fn advance(
        shown: &mut Self,
        after: Self,
        dirty: &mut Option<std::collections::BTreeSet<String>>,
    ) {
        let before = std::mem::replace(shown, after);
        match (before, &*shown) {
            (Self::Page, _) | (_, Self::Page) => *dirty = None,
            (
                Self::Range {
                    block_id: b1,
                    hidden: h1,
                },
                Self::Range {
                    block_id: b2,
                    hidden: h2,
                },
            ) if b1 == *b2 && h1 == *h2 => {
                if let Some(set) = dirty {
                    set.insert(b1);
                }
            }
            (Self::Range { .. }, _) | (_, Self::Range { .. }) => *dirty = None,
            (before, after) => {
                if let Some(set) = dirty {
                    for shown in [before, after.clone()] {
                        if let Self::Block(block_id) = shown {
                            set.insert(block_id);
                        }
                    }
                }
            }
        }
    }
}

pub(crate) struct PreeditRangeTarget {
    pub(crate) parent_id: String,
    pub(crate) slot: usize,
    pub(crate) block_id: String,
    pub(crate) hidden: Vec<String>,
}

pub(crate) enum BodyPreeditTarget {
    Block(String),
    Range(PreeditRangeTarget),
}

pub(super) fn is_range_preedit_text_endpoint(node: &BlockNode) -> bool {
    match &node.content {
        BlockContent::Paragraph {
            kind,
            collapsed: false,
            ..
        } => kind.heading_level().is_none(),
        BlockContent::List {
            kind,
            collapsed: false,
            ..
        } => *kind != blocksuite_playground_doc::schema::ListType::Numbered,
        BlockContent::Code { .. } => true,
        _ => false,
    }
}

fn is_range_preedit_intermediate(node: &BlockNode) -> bool {
    is_range_preedit_text_endpoint(node)
        || matches!(
            node.content,
            BlockContent::Divider
                | BlockContent::Image { .. }
                | BlockContent::Bookmark { .. }
                | BlockContent::Latex { .. }
        )
}

fn is_numbered_list(node: &BlockNode) -> bool {
    matches!(
        node.content,
        BlockContent::List {
            kind: blocksuite_playground_doc::schema::ListType::Numbered,
            ..
        }
    )
}

/// Cached body-preedit snapshot keyed by exact identity of the base snapshot, revisions,
/// active content scope, replacement endpoints, and preedit text (zero hash collisions,
/// strong `Arc` prevents ABA pointer reuse).
pub(crate) struct CachedPreeditSnapshot {
    base: Arc<PageSnapshot>,
    doc_rev: u64,
    page_rev: u64,
    scope_root: Option<String>,
    start: DocPoint,
    end: DocPoint,
    text: String,
    patched: Arc<PageSnapshot>,
}

impl PlaygroundView {
    /// Collapse a composition whose range lost one end or reversed block order to its start.
    /// If the start is gone, keep the end that is left. The commit replaces no other text.
    pub(crate) fn collapse_composition(&mut self) -> Option<DocumentSelection> {
        let pre = self.editor.preedit.as_ref()?;
        let mut at = pre.replacement.clone();
        let snapshot = self.snapshot.as_ref()?;
        let left = |id: &str| self.is_block_addressable_in_current_mode(snapshot, id);
        let focus_left = left(&at.focus_block_id);
        // With both ends left, the composition stays at the start of the range.
        if left(&at.anchor_block_id) && !(pre.backward && focus_left) {
            at.focus_block_id.clone_from(&at.anchor_block_id);
            at.focus = at.anchor.clone();
        } else if !focus_left {
            return None;
        } else {
            at.anchor_block_id.clone_from(&at.focus_block_id);
            at.anchor = at.focus.clone();
        }
        let caret = self.page()?.resolve_selection_snapshot(&at).ok()??.anchor;
        let pre = self.editor.preedit.as_mut()?;
        pre.replacement = at;
        pre.backward = false;
        Some(DocumentSelection::caret(DocPoint::new(caret.0, caret.1)))
    }

    /// Drop all internal strong and weak references to the cached [`PageSnapshot`] before
    /// reading from `SnapshotReadCache`, so exclusive `Arc::get_mut` patching succeeds
    /// without cloning the page tree.
    pub(crate) fn drop_snapshot_holders_before_refresh(&mut self) {
        self.snapshot = None;
        self.preedit_snapshot_cache.borrow_mut().take();
        self.external_drop_gaps.clear();
        self.edgeless.note_headers.drop_snapshot_weak();
        self.table_empty_tail_cache.clear();
    }
    /// The text of the block where the composition starts: the stored text before the start,
    /// the preedit, and the stored text after the end.
    fn composed_text(&self, start: &DocPoint, end: &DocPoint) -> Option<RichText> {
        let pre = self.editor.preedit.as_ref()?;
        let plain = self.display_text()?.into_owned();
        let rich = |p: &DocPoint| {
            self.page()?
                .read_editable_text(&p.block_id)
                .ok()
                .map(|(r, _)| r)
        };
        let (mut delta, _) = split_delta(&rich(start)?.delta, start.offset()).ok()?;
        let (_, right) = split_delta(&rich(end)?.delta, end.offset()).ok()?;
        delta.push(TextDeltaOp::Insert {
            insert: TextInsert::Text(pre.text.clone()),
            format: None,
        });
        delta.extend(right);
        Some(RichText { delta, plain })
    }

    /// The target of a composition that the Page pass shows with [`TextPreedit`]: either one
    /// shown leaf text block, or a contiguous top-level range of unfolded leaf siblings inside
    /// a Page-visible note. Other compositions fall back to a patched copy of the page.
    pub(crate) fn body_preedit_target(&self) -> Option<BodyPreeditTarget> {
        if self.mode != PlaygroundMode::Page
            || self.inline_preedit_needs_snapshot()
            || !matches!(self.active_content_scope(), ContentScope::Page)
            || self.editor.preedit.is_none()
        {
            return None;
        }
        let (_, layout) = self.layout.as_ref()?;
        let (start, end) = self.composition_endpoints()?;
        let base = self.page_snapshot()?;
        if start.block_id == end.block_id {
            let node = base.block(&start.block_id)?;
            let leaf_text = matches!(
                node.content,
                BlockContent::Paragraph { .. }
                    | BlockContent::List { .. }
                    | BlockContent::Code { .. }
            ) && node.children.is_empty();
            // A block inside a collapsed section has no laid-out block to show the preedit in.
            let block = layout.block(&start.block_id).filter(|_| leaf_text)?;
            return Some(BodyPreeditTarget::Block(block.block_id.clone()));
        }

        let blocks = RangeBlocks::between_in_scope(
            base,
            &ContentScope::Page,
            &start.block_id,
            &end.block_id,
        )?;
        if !blocks.survivors.is_empty() {
            return None;
        }
        let mut hidden = blocks.intermediate;
        hidden.push(end.block_id.clone());
        if hidden.is_empty() || hidden.len() > 64 || hidden.iter().any(|id| id == &start.block_id) {
            return None;
        }

        let root = base.root.as_ref()?;
        let (parent, slot) = root.children.iter().find_map(|child| {
            if !child.is_page_visible_note() {
                return None;
            }
            let slot = child.children.iter().position(|n| n.id == start.block_id)?;
            Some((child, slot))
        })?;
        let after_slot = slot.checked_add(1)?.checked_add(hidden.len())?;
        if after_slot > parent.children.len() {
            return None;
        }
        let start_node = &parent.children[slot];
        let end_node = &parent.children[slot + hidden.len()];
        if !is_range_preedit_text_endpoint(start_node) || !is_range_preedit_text_endpoint(end_node)
        {
            return None;
        }
        for (offset, hid) in hidden.iter().enumerate() {
            let child = &parent.children[slot + 1 + offset];
            if child.id != *hid {
                return None;
            }
            if offset + 1 < hidden.len() && !is_range_preedit_intermediate(child) {
                return None;
            }
        }
        let all_plain_visible = parent.children[slot..after_slot].iter().all(|n| {
            n.children.is_empty()
                && !n.is_edgeless_only()
                && !self.flow.local_collapsed.contains(&n.id)
                && !self.flow.local_expanded.contains(&n.id)
        });
        if !all_plain_visible || self.flow.under_collapsed_heading(&parent.children[..slot]) {
            return None;
        }
        let prev_visible = parent.children[..slot]
            .iter()
            .rev()
            .find(|n| !n.is_edgeless_only());
        let next_visible = parent.children[after_slot..]
            .iter()
            .find(|n| !n.is_edgeless_only());
        if prev_visible.is_some_and(is_numbered_list) || next_visible.is_some_and(is_numbered_list)
        {
            return None;
        }
        layout.block(&start.block_id)?;
        Some(BodyPreeditTarget::Range(PreeditRangeTarget {
            parent_id: parent.id.clone(),
            slot,
            block_id: start.block_id,
            hidden,
        }))
    }

    pub(crate) fn body_text_preedit_with_range(
        &self,
    ) -> Option<(TextPreedit, Option<(String, usize)>)> {
        let target = self.body_preedit_target()?;
        let (start, end) = self.composition_endpoints()?;
        let text = self.composed_text(&start, &end)?;
        match target {
            BodyPreeditTarget::Block(block_id) => Some((
                TextPreedit {
                    block_id,
                    text,
                    hidden_blocks: Vec::new(),
                },
                None,
            )),
            BodyPreeditTarget::Range(range) => Some((
                TextPreedit {
                    block_id: range.block_id,
                    text,
                    hidden_blocks: range.hidden,
                },
                Some((range.parent_id, range.slot)),
            )),
        }
    }

    #[cfg(test)]
    pub(crate) fn body_text_preedit(&self) -> Option<TextPreedit> {
        self.body_text_preedit_with_range()
            .map(|(preedit, _)| preedit)
    }

    pub(crate) fn preedit_snapshot(&self) -> Option<PageSnapshot> {
        if self.inline_preedit_needs_snapshot()
            && let Some(snapshot) = self.page_snapshot()
        {
            let mut snapshot = clone_inline_preedit_snapshot(snapshot);
            if self.apply_table_cell_preedit_to_snapshot(&mut snapshot)
                || self.apply_database_cell_preedit_to_snapshot(&mut snapshot)
            {
                return Some(snapshot);
            }
        }
        let (start, end) = self.composition_endpoints()?;
        let RichText { delta, plain } = self.composed_text(&start, &end)?;
        let base = self.page_snapshot()?;
        // The copy changes its tree below, and a lookup before that can leave it an old index.
        let range = if start.block_id != end.block_id {
            let scope = self.active_content_scope();
            let blocks =
                RangeBlocks::between_in_scope(base, &scope, &start.block_id, &end.block_id)?;
            let leaf_parent = if blocksuite_playground_doc::schema::is_leaf_flavour(
                &base.block(&start.block_id)?.flavour,
            ) {
                Some(&parent_of(base, &start.block_id)?.0.id)
            } else {
                None
            };
            Some((blocks, leaf_parent))
        } else {
            None
        };
        let mut snapshot = clone_page_preedit_snapshot(base);
        if let Some((blocks, leaf_parent)) = range {
            let root = snapshot.root.as_mut()?;
            let children: Vec<_> = blocks
                .survivors
                .iter()
                .filter_map(|id| root.walk().find(|node| node.id == *id).cloned())
                .collect();
            fn prune(node: &mut BlockNode, hidden: &[String], end: &str) {
                node.children.retain_mut(|child| {
                    if child.id == end || hidden.contains(&child.id) {
                        return false;
                    }
                    prune(child, hidden, end);
                    true
                });
            }
            prune(root, &blocks.intermediate, &end.block_id);
            if root.id == start.block_id {
                if let Some(note) = root.children.iter_mut().find(|n| n.is_page_visible_note()) {
                    note.children.splice(0..0, children);
                }
            } else if let Some(parent_id) = leaf_parent {
                let parent = node_mut(root, parent_id)?;
                let slot = parent
                    .children
                    .iter()
                    .position(|child| child.id == start.block_id)?
                    + 1;
                parent.children.splice(slot..slot, children);
            } else {
                node_mut(root, &start.block_id)?.children.extend(children);
            }
        }
        match &mut node_mut(snapshot.root.as_mut()?, &start.block_id)?.content {
            BlockContent::Code { text, .. } => *text = plain,
            BlockContent::Page { title: rich }
            | BlockContent::Paragraph { text: rich, .. }
            | BlockContent::List { text: rich, .. } => *rich = RichText { delta, plain },
            _ => return None,
        }
        Some(snapshot)
    }
    /// Active Page-mode IME preedit shift for mapping remote collaborator selections onto
    /// the displayed layout. Returns `None` with zero allocations when no preedit is shown.
    pub(crate) fn preedit_presence_shift(&self) -> Option<PreeditPresenceShift<'_>> {
        let pre = self.editor.preedit.as_ref()?;
        if matches!(self.shown_preedit, ShownPreedit::None) || self.inline_preedit_needs_snapshot()
        {
            return None;
        }
        let (start, end) = self.composition_endpoints()?;
        let preedit_utf16_len = pre.text.encode_utf16().count();
        let start_offset = usize::try_from(start.offset()).unwrap_or(usize::MAX);
        let end_offset = usize::try_from(end.offset()).unwrap_or(usize::MAX);
        let hidden_blocks = if start.block_id == end.block_id {
            Cow::Borrowed(&[][..])
        } else if let ShownPreedit::Range { block_id, hidden } = &self.shown_preedit
            && *block_id == start.block_id
        {
            Cow::Borrowed(hidden.as_slice())
        } else {
            let base = self.page_snapshot()?;
            let blocks = RangeBlocks::between_in_scope(
                base,
                &self.active_content_scope(),
                &start.block_id,
                &end.block_id,
            )?;
            let mut hidden = blocks.intermediate;
            hidden.push(end.block_id.clone());
            Cow::Owned(hidden)
        };
        Some(PreeditPresenceShift {
            start_block_id: Cow::Owned(start.block_id),
            start_offset,
            end_block_id: Cow::Owned(end.block_id),
            end_offset,
            preedit_utf16_len,
            hidden_blocks,
        })
    }

    /// Cached body-preedit snapshot shared across frames while base snapshot, revisions,
    /// content scope, replacement endpoints, and preedit text remain identical.
    /// Inline table/database preedit and non-composing states clear the cache immediately.
    pub(crate) fn preedit_snapshot_rc(&self) -> Option<Arc<PageSnapshot>> {
        if self.has_inline_preedit() {
            self.preedit_snapshot_cache.borrow_mut().take();
            return self.preedit_snapshot().map(Arc::new);
        }
        let Some(pre) = self
            .editor
            .preedit
            .as_ref()
            .filter(|_| self.body_preedit_target().is_none())
        else {
            self.preedit_snapshot_cache.borrow_mut().take();
            return None;
        };
        let (Some(base), Some(page), Some((start, end))) = (
            self.snapshot.as_ref(),
            self.page(),
            self.composition_endpoints(),
        ) else {
            self.preedit_snapshot_cache.borrow_mut().take();
            return None;
        };
        let page_rev = page.revision();
        let scope_root = match self.active_content_scope() {
            ContentScope::Page => None,
            ContentScope::SpatialBlock(id) => Some(id),
        };
        if let Some(cached) = self.preedit_snapshot_cache.borrow().as_ref()
            && Arc::ptr_eq(&cached.base, base)
            && cached.doc_rev == self.doc_rev
            && cached.page_rev == page_rev
            && cached.scope_root.as_deref() == scope_root
            && cached.start == start
            && cached.end == end
            && cached.text == pre.text
        {
            return Some(Arc::clone(&cached.patched));
        }
        let Some(patched) = self.preedit_snapshot().map(Arc::new) else {
            self.preedit_snapshot_cache.borrow_mut().take();
            return None;
        };
        *self.preedit_snapshot_cache.borrow_mut() = Some(CachedPreeditSnapshot {
            base: Arc::clone(base),
            doc_rev: self.doc_rev,
            page_rev,
            scope_root: scope_root.map(str::to_owned),
            start,
            end,
            text: pre.text.clone(),
            patched: Arc::clone(&patched),
        });
        Some(patched)
    }
}

fn clone_page_preedit_snapshot(snapshot: &PageSnapshot) -> PageSnapshot {
    #[cfg(test)]
    super::tests_preedit_block::PAGE_SNAPSHOT_CLONES.with(|count| count.set(count.get() + 1));
    snapshot.clone()
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use ui::{AppContext as _, EntityInputHandler as _};

    use super::*;
    use crate::{DocState, HOME_PAGE_ID};

    fn setup_code_and_paragraphs_view() -> (
        std::rc::Rc<ui::HeadlessPlatform>,
        ui::ApplicationHandle,
        ui::WindowHandle<PlaygroundView>,
    ) {
        let mut doc = DocState::new(HOME_PAGE_ID, 17).unwrap();
        doc.workspace.create_page(HOME_PAGE_ID, "Doc", 0).unwrap();
        let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
        let title = BlockSpec::Page {
            title: "Doc".into(),
        };
        page.add_block("root", title, None, None, 0).unwrap();
        let note = BlockSpec::Note { xywh: None };
        page.add_block("note", note, Some("root"), None, 0).unwrap();
        let code = BlockSpec::Code {
            text: "code".into(),
            language: None,
            caption: String::new(),
        };
        page.add_block("code", code, Some("note"), None, 0).unwrap();
        for n in 0..70 {
            let text = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "text".into(),
            };
            page.add_block(format!("p{n}"), text, Some("note"), None, 0)
                .unwrap();
        }
        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let window = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| view.set_document(doc, cx))
                .unwrap()
        });
        platform.windows()[0].request_frame();
        (platform, app, window)
    }

    #[test]
    fn preedit_from_a_code_block_removes_the_range_and_leaves_no_index_of_the_old_tree() {
        let (_platform, app, window) = setup_code_and_paragraphs_view();
        app.update(|cx| {
            window
                .update(cx, |view, w, cx| {
                    let selection = DocumentSelection {
                        anchor: DocPoint::new("code", 2),
                        focus: DocPoint::new("p67", 2),
                    };
                    view.select_document_range(selection, w, cx);
                    view.replace_and_mark_text_in_range(None, "ni", None, w, cx);
                    // The page is long enough for an index, and the shown copy is not.
                    assert!(view.page_snapshot().unwrap().ensure_indexed());
                    let shown = view.preedit_snapshot().unwrap();
                    assert!(!shown.ensure_indexed());
                    let note = shown.block("note").unwrap();
                    let ids: Vec<_> = note.children.iter().map(|node| &*node.id).collect();
                    assert_eq!(ids, ["code", "p68", "p69"]);
                })
                .unwrap();
        });
    }

    #[test]
    fn reversed_cross_block_preedit_normalizes_presence_shift_and_clears_on_cancel() {
        let (platform, app, window) = setup_code_and_paragraphs_view();
        app.update(|cx| {
            window
                .update(cx, |view, w, cx| {
                    view.select_document_range(
                        DocumentSelection {
                            anchor: DocPoint::new("p3", 2),
                            focus: DocPoint::new("p1", 1),
                        },
                        w,
                        cx,
                    );
                    view.replace_and_mark_text_in_range(None, "你好", None, w, cx);
                })
                .unwrap();
        });
        platform.windows()[0].request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            window
                .update(cx, |view, w, cx| {
                    let shift = view
                        .preedit_presence_shift()
                        .expect("active reversed cross-block preedit shift");
                    assert_eq!(shift.start_block_id.as_ref(), "p1");
                    assert_eq!(shift.start_offset, 1);
                    assert_eq!(shift.end_block_id.as_ref(), "p3");
                    assert_eq!(shift.end_offset, 2);
                    assert_eq!(shift.preedit_utf16_len, 2);
                    assert_eq!(shift.hidden_blocks.as_ref(), ["p2", "p3"]);

                    view.clear_composition(w, cx);
                    assert!(view.preedit_presence_shift().is_none());
                })
                .unwrap();
        });
    }

    #[test]
    fn showcase_ime_preedit_shifts_remote_presence_selection_and_caret() {
        let platform = ui::HeadlessPlatform::new(800, 600, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let window = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        let headless = platform.windows().pop().unwrap();
        headless.request_frame();
        platform.run_until_parked();

        // Capture baseline Ada selection & caret bounds before IME preedit.
        let (ada_id, base_sel, base_caret, intro_block_id, ada_start) = app.update(|cx| {
            window
                .update(cx, |view, window, _| {
                    let palette = view.theme.palette();
                    let presences = view.remote_presences(&palette);
                    let ada = presences
                        .iter()
                        .find(|p| p.name == "Ada")
                        .expect("showcase Ada presence");
                    let sel = ada.selection.as_ref().expect("Ada text selection");
                    let elements = &window.frame_snapshot().elements;
                    let base_sel =
                        elements[&format!("page.presence.{}.selection.0", ada.client_id)].bounds;
                    let base_caret =
                        elements[&format!("page.presence.{}.caret", ada.client_id)].bounds;
                    (
                        ada.client_id,
                        base_sel,
                        base_caret,
                        sel.from.block_id.clone(),
                        sel.from.index as u64,
                    )
                })
                .unwrap()
        });

        // Insert IME preedit ("nihao", then CJK+emoji "你好😀") at Ada's selection start.
        for preedit_text in ["nihao", "你好😀"] {
            app.update(|cx| {
                window
                    .update(cx, |view, w, cx| {
                        view.clear_composition(w, cx);
                        view.select_document_range(
                            DocumentSelection::caret(DocPoint::new(
                                intro_block_id.clone(),
                                ada_start,
                            )),
                            w,
                            cx,
                        );
                        let utf16_len = preedit_text.encode_utf16().count();
                        view.replace_and_mark_text_in_range(
                            None,
                            preedit_text,
                            Some(utf16_len..utf16_len),
                            w,
                            cx,
                        );
                    })
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();

            app.update(|cx| {
                window
                    .update(cx, |_, window, _| {
                        let elements = &window.frame_snapshot().elements;
                        let local_caret = elements["page.local_caret"].bounds;
                        let shifted_sel =
                            elements[&format!("page.presence.{ada_id}.selection.0")].bounds;
                        let shifted_caret =
                            elements[&format!("page.presence.{ada_id}.caret")].bounds;
                        assert!(
                            shifted_sel.x > base_sel.x + 10.0,
                            "{preedit_text}: Ada selection must shift right: base={base_sel:?}, shifted={shifted_sel:?}"
                        );
                        assert!(
                            shifted_sel.x >= local_caret.x - 2.0,
                            "{preedit_text}: Ada selection must start at/after local caret: local_caret={local_caret:?}, shifted_sel={shifted_sel:?}"
                        );
                        assert!(
                            shifted_caret.x > base_caret.x + 10.0,
                            "{preedit_text}: Ada caret must shift right: base={base_caret:?}, shifted={shifted_caret:?}"
                        );
                        assert!(
                            (shifted_sel.width - base_sel.width).abs() <= 2.0,
                            "{preedit_text}: Ada selection width must stay intact: base={}, shifted={}",
                            base_sel.width,
                            shifted_sel.width
                        );
                    })
                    .unwrap();
            });
        }
    }
}
