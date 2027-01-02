//! `Create linked doc` (BlockSuite `0.27.5` `render-linked-doc.ts`): after the title dialog, a
//! new document is built from the moved content and given to the host directory as its initial
//! state, and the source document replaces the content with a card to it in one undo step.

use std::collections::HashSet;

use blocksuite_playground_doc::{
    DocError, DocResult,
    read::{BlockContent, BlockNode, PageSnapshot},
    schema::{BlockSpec, ParagraphType},
    session::{PageDocSession, PastedBlockNode},
};
use ui::{Context, Window};

use crate::{
    PlaygroundView,
    directory::{EditorDocMode, EditorDocSummary},
};

use super::LinkedDocSource;

fn directory_error(err: crate::directory::DirectoryError) -> DocError {
    DocError::InvalidState(err.to_string())
}

/// The blocks of `ids` whose ancestors are not in `ids`, in document order, with their parent
/// and their slot in it. Each one moves with its whole subtree.
fn top_blocks<'a>(
    snapshot: &'a PageSnapshot,
    ids: &[String],
) -> Vec<(String, &'a BlockNode, usize)> {
    let selected: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut tops = Vec::new();
    let mut pending: Vec<_> = snapshot.root.iter().map(|root| (root, None, 0)).collect();
    while let Some((block, parent, slot)) = pending.pop() {
        if let Some(parent) = parent.filter(|_| selected.contains(block.id.as_str())) {
            tops.push((parent, block, slot));
            continue;
        }
        pending.extend(
            block
                .children
                .iter()
                .enumerate()
                .rev()
                .map(|(slot, child)| (child, Some(block.id.clone()), slot)),
        );
    }
    tops
}

/// The text of `block` when it is a heading (`getTitleFromSelectedModels`).
fn heading_text(block: &BlockNode) -> Option<String> {
    match &block.content {
        BlockContent::Paragraph {
            kind:
                ParagraphType::H1
                | ParagraphType::H2
                | ParagraphType::H3
                | ParagraphType::H4
                | ParagraphType::H5
                | ParagraphType::H6,
            text,
            ..
        } => Some(text.plain.clone()),
        _ => None,
    }
}

impl PlaygroundView {
    /// Create a linked document through the host directory with a root and a surface block,
    /// let `build` add its content, and hand the complete state to the directory, which
    /// persists it with the document. The new document has no undo history.
    pub(crate) fn create_seeded_linked_doc(
        &mut self,
        title: &str,
        mode: EditorDocMode,
        now: u64,
        build: impl FnOnce(&mut PageDocSession, &str, &str) -> DocResult,
    ) -> DocResult<EditorDocSummary> {
        let summary = self
            .doc_directory_mut()
            .create_linked_doc(title, mode, None)
            .map_err(directory_error)?;
        let doc_id = summary.id.as_str().to_owned();
        let root = self.fresh_block_id();
        let surface = self.fresh_block_id();
        let page = self.state.workspace.ensure_page(&doc_id)?;
        page.add_block(
            &root,
            BlockSpec::Page {
                title: title.to_owned(),
            },
            None,
            None,
            now,
        )?;
        page.add_block(&surface, BlockSpec::Surface, Some(&root), None, now)?;
        build(page, &root, &surface)?;
        page.clear_undo_history()?;
        let update = page.encode_update_v1()?;
        self.ensure_workspace_page_and_broadcast(&summary, now)
            .map_err(directory_error)?;
        self.send_page_update(&doc_id, update.clone());
        self.doc_directory_mut()
            .seed_created_doc(&summary.id, update)
            .map_err(directory_error)?;
        Ok(summary)
    }

    /// Open the `Create linked doc` title dialog for the blocks that the text or whole-block
    /// selection touches, prefilled with the first block when it is a heading.
    pub(crate) fn run_create_linked_doc_from_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.is_editor_write_blocked() {
            return Ok(());
        }
        let ids = self.format_selection_block_ids();
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(());
        };
        let tops = top_blocks(&snapshot, &ids);
        let lock_index = crate::editor_session::SnapshotLockIndex::new(&snapshot);
        if tops.iter().any(|(_, block, _)| {
            lock_index.is_block_locked(&block.id)
                || crate::editor_session::any_locked_in_subtree(block, &lock_index)
        }) {
            return Ok(());
        }
        let Some((_, first, _)) = tops.first() else {
            return Ok(());
        };
        let autofill = heading_text(first).unwrap_or_default();
        let anchor = first.id.clone();
        let blocks = tops.iter().map(|(_, block, _)| block.id.clone()).collect();
        self.editor.selection = None;
        self.clear_block_selection_fields();
        let now = self.now_ms(cx);
        self.overlays.open_linked_doc_title_prompt(
            anchor,
            LinkedDocSource::Blocks(blocks),
            autofill,
            now,
        );
        self.editor_focus.focus(window, cx);
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
        Ok(())
    }

    /// Carry out a `Create linked doc` whose title the dialog confirmed.
    pub(crate) fn run_create_linked_doc(
        &mut self,
        source: LinkedDocSource,
        title: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        match source {
            LinkedDocSource::Blocks(ids) => {
                self.move_blocks_into_linked_doc(&ids, title, window, cx)
            }
            LinkedDocSource::Note(id) => {
                self.edgeless_move_note_into_linked_doc(&id, title, cx);
                Ok(())
            }
            LinkedDocSource::Elements(ids) => {
                self.edgeless_move_elements_into_linked_doc(&ids, title, cx);
                Ok(())
            }
        }
    }

    /// Move the blocks of `ids` with their subtrees, unchanged, into a new linked page titled
    /// `title`, and put an `affine:embed-linked-doc` card in place of the first one, in one undo
    /// step of this document.
    fn move_blocks_into_linked_doc(
        &mut self,
        ids: &[String],
        title: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.is_page_write_readonly() {
            return Ok(());
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(());
        };
        let tops = top_blocks(&snapshot, ids);
        let lock_index = crate::editor_session::SnapshotLockIndex::new(&snapshot);
        if tops.iter().any(|(_, block, _)| {
            lock_index.is_block_locked(&block.id)
                || crate::editor_session::any_locked_in_subtree(block, &lock_index)
        }) {
            return Ok(());
        }
        let Some((first_parent, _, first_slot)) = tops.first().cloned() else {
            return Ok(());
        };
        let top_ids: Vec<_> = tops.iter().map(|(_, block, _)| block.id.clone()).collect();
        let (copies, _) = self.copied_block_trees(&top_ids)?;
        let note = self.fresh_block_id();
        let note_tree = PastedBlockNode {
            entries: BlockSpec::Note { xywh: None }.into_yblock_entries(&note),
            id: note,
            children: copies,
        };
        let now = self.now_ms(cx) as u64;
        let summary =
            self.create_seeded_linked_doc(title, EditorDocMode::Page, now, |page, _, _| {
                page.paste_edgeless_batch(Vec::new(), None, vec![note_tree], now)
                    .map(drop)
            })?;
        let card = self.fresh_block_id();
        let removed: Vec<(String, String)> = tops
            .iter()
            .map(|(parent, block, _)| (parent.clone(), block.id.clone()))
            .collect();
        let before = self.selection_snapshot();
        let page = self.page_mut()?;
        let commit = page.structural_edit(now, |page| {
            page.add_block(
                &card,
                BlockSpec::EmbedLinkedDoc {
                    page_id: summary.id.as_str().to_owned(),
                    style: "horizontal".into(),
                    caption: String::new(),
                },
                Some(&first_parent),
                Some(first_slot as u64),
                now,
            )?;
            for (parent, id) in &removed {
                page.delete_block_subtree(parent, id, now)?;
            }
            Ok(())
        })?;
        let has_commit = commit.is_some();
        if has_commit && let Some(before) = before {
            page.set_undo_selection_snapshot(before)?;
        }
        self.editor.selection = None;
        self.clear_block_selection_fields();
        self.did_edit(commit, None, window, cx);
        if has_commit {
            self.emit_linked_doc_created_notice(cx);
        }
        Ok(())
    }
}
