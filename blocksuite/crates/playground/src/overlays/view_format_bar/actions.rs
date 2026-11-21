//! `FormatToolbar` actions and trailing-canvas click handler.

use super::{Any, BlockAlign, BlockMenuAction, BlockSpec, Context, DocPoint, DocResult};
use super::{
    DocumentSelection, EquationTarget, FlowKind, FormatMoreAction, OverlayEvent, PlaygroundView,
    SessionValue, TextAttributes, TextDeltaOp, TextInsert, Window, marks_in_range, slice_utf16,
    view_link_popup,
};

use blocksuite_playground_doc::read::PageSnapshot;

use crate::{
    block_flow::FlowLayout,
    editor_session::RangeBlocks,
    overlays::{SlashCommand, find_parent, outermost_callout_of},
};

impl PlaygroundView {
    /// Apply dual-field `Text` + `Link` edit: replaces display text (if modified on a single-block
    /// selection) and sets the `link` mark in one atomic undo step.
    pub(crate) fn apply_link_with_display_text(
        &mut self,
        url: Option<String>,
        expected_prev_url: Option<String>,
        expected_prev_text: Option<String>,
        display_text: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let Some(new_text) = display_text else {
            return self.format_selection(None, Some((url, expected_prev_url)), window, cx);
        };
        let Some(url_str) = url.clone() else {
            return self.format_selection(None, Some((url, expected_prev_url)), window, cx);
        };
        let Some(selection) = self.editor.selection.clone() else {
            return Ok(());
        };
        if selection.anchor.block_id != selection.focus.block_id {
            return self.format_selection(None, Some((url, expected_prev_url)), window, cx);
        }
        let block_id = selection.anchor.block_id.clone();
        let raw_from = selection.anchor.offset().min(selection.focus.offset()) as usize;
        let raw_to = selection.anchor.offset().max(selection.focus.offset()) as usize;
        if raw_to <= raw_from {
            return Ok(());
        }
        let Some((doc_text, _)) = self
            .page()
            .and_then(|p| p.read_editable_text(&block_id).ok())
        else {
            return Ok(());
        };
        let live_len: usize = doc_text
            .delta
            .iter()
            .map(|op| match op {
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(s),
                    ..
                } => s.encode_utf16().count(),
                TextDeltaOp::Insert {
                    insert: TextInsert::Embed(_),
                    ..
                } => 1,
                _ => 0,
            })
            .sum();
        if raw_to > live_len {
            return Ok(());
        }
        if let Some(prev_text) = expected_prev_text.as_deref()
            && slice_utf16(&doc_text.plain, raw_from, raw_to) != prev_text
        {
            return Ok(());
        }
        let (from, to) = if let Some(prev_url) = expected_prev_url.as_deref() {
            let spans =
                view_link_popup::matching_link_subranges(&doc_text, raw_from, raw_to, prev_url);
            if spans.as_slice() != [(raw_from, raw_to)] {
                return Ok(());
            }
            (raw_from as u64, raw_to as u64)
        } else {
            (raw_from as u64, raw_to as u64)
        };

        // Preserve shared inline formatting attributes across `[from, to)` while updating `link`.
        let shared = marks_in_range(&doc_text, from as usize, to as usize);
        let mut attrs = TextAttributes::new();
        for (on, k) in [
            (shared.bold, "bold"),
            (shared.italic, "italic"),
            (shared.underline, "underline"),
            (shared.strike, "strike"),
            (shared.code, "code"),
        ] {
            if on {
                attrs.insert(k.to_string(), Any::True);
            }
        }
        if let Some(c) = shared.color {
            attrs.insert("color".to_string(), Any::String(c));
        }
        if let Some(bg) = shared.background {
            attrs.insert("background".to_string(), Any::String(bg));
        }
        attrs.insert("link".to_string(), Any::String(url_str));

        let prop_key = self.editable_prop_for_block(&block_id);
        let new_len = new_text.encode_utf16().count() as u64;
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let mut delta = Vec::new();
        if from > 0 {
            delta.push(TextDeltaOp::Retain {
                retain: from,
                format: None,
            });
        }
        delta.push(TextDeltaOp::Delete { delete: to - from });
        delta.push(TextDeltaOp::Insert {
            insert: TextInsert::Text(new_text),
            format: Some(attrs),
        });
        let commit = page.apply_text_delta(&block_id, prop_key, &delta, now)?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        page.stop_capturing()?;
        self.editor.selection = Some(DocumentSelection {
            anchor: DocPoint::new(&block_id, from),
            focus: DocPoint::new(&block_id, from + new_len),
        });
        self.editor.last_typing = None;
        self.did_edit(commit, Some(&block_id), window, cx);
        Ok(())
    }

    /// Convert the current text selection into an inline LaTeX equation chip (`latex` attribute on a
    /// single space) and open `EquationEditor` pre-filled with the selected text.
    pub(crate) fn run_inline_equation_from_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let Some(selection) = self.editor.selection.clone() else {
            return Ok(());
        };
        if selection.empty() || selection.anchor.block_id != selection.focus.block_id {
            return Ok(());
        }
        let block_id = selection.anchor.block_id.clone();
        let from = selection.anchor.offset().min(selection.focus.offset());
        let to = selection.anchor.offset().max(selection.focus.offset());
        let initial = self
            .flow_layout()
            .and_then(|layout| self.single_block_selected_text(&selection, &layout))
            .unwrap_or_default();
        let prop_key = self.editable_prop_for_block(&block_id);
        let Some((doc_text, _)) = self
            .page()
            .and_then(|p| p.read_editable_text(&block_id).ok())
        else {
            return Ok(());
        };
        let live_len = doc_text.plain.encode_utf16().count() as u64;
        let to = to.min(live_len);
        if from > to {
            return Ok(());
        }
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let mut delta = Vec::new();
        if from > 0 {
            delta.push(TextDeltaOp::Retain {
                retain: from,
                format: None,
            });
        }
        if to > from {
            delta.push(TextDeltaOp::Delete { delete: to - from });
        }
        delta.push(TextDeltaOp::Insert {
            insert: TextInsert::Text(" ".to_string()),
            format: Some(TextAttributes::from([(
                "latex".to_string(),
                Any::String(initial.clone()),
            )])),
        });
        let commit = page.apply_text_delta(&block_id, prop_key, &delta, now)?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        page.stop_capturing()?;
        self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(&block_id, from + 1)));
        self.editor.last_typing = None;
        self.did_edit(commit, Some(&block_id), window, cx);
        self.dispatch_overlay_event(
            OverlayEvent::OpenEquationEditor {
                target: EquationTarget::Inline {
                    block_id,
                    utf16_offset: from,
                },
                initial,
            },
            window,
            cx,
        );
        Ok(())
    }

    /// Execute an action from the desktop format toolbar More menu.
    pub(crate) fn run_format_more(
        &mut self,
        action: FormatMoreAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let mapped = match action {
            FormatMoreAction::CopyMarkdown => {
                let slice = if self.editor.selection.is_some() {
                    self.clipboard_slice()
                } else {
                    self.block_selection_slice()
                };
                self.copy_markdown(slice, cx);
                return Ok(());
            }
            FormatMoreAction::CopyLink => {
                if self.mode == crate::PlaygroundMode::Page {
                    let ids = self.format_selection_block_ids();
                    self.copy_page_block_link(&ids, cx);
                }
                return Ok(());
            }
            FormatMoreAction::Copy => BlockMenuAction::Copy,
            FormatMoreAction::Duplicate => BlockMenuAction::Duplicate,
            FormatMoreAction::Delete => BlockMenuAction::Delete,
        };
        let block_id = self
            .editor
            .selection
            .as_ref()
            .map(|s| s.focus.block_id.clone())
            .or_else(|| self.editor.block_selection.first().cloned());
        if let Some(block_id) = block_id {
            self.execute_block_menu_action(&block_id, mapped, window, cx)?;
        }
        Ok(())
    }

    pub(in crate::overlays) fn format_selection_block_ids(&self) -> Vec<String> {
        let Some(snapshot) = self.page_snapshot() else {
            return Vec::new();
        };
        if self.editor.selection.is_some() {
            return self.flow_layout().map_or_else(Vec::new, |layout| {
                self.format_text_block_ids(snapshot, &layout)
            });
        }
        snapshot
            .root
            .iter()
            .flat_map(|root| root.walk())
            .filter(|block| self.editor.block_selection.contains(&block.id))
            .map(|block| block.id.clone())
            .collect()
    }

    pub(super) fn format_text_block_ids(
        &self,
        snapshot: &PageSnapshot,
        layout: &FlowLayout,
    ) -> Vec<String> {
        let Some((start, end, _, _, _)) = self
            .editor
            .selection
            .as_ref()
            .filter(|selection| !selection.empty())
            .and_then(|selection| selection.ordered(layout))
        else {
            return Vec::new();
        };
        if start.block_id == end.block_id {
            return vec![start.block_id.clone()];
        }
        let Some(range) = RangeBlocks::between_in_scope(
            snapshot,
            &self.active_content_scope(),
            &start.block_id,
            &end.block_id,
        ) else {
            return Vec::new();
        };
        std::iter::once(start.block_id.clone())
            .chain(range.intermediate)
            .chain(std::iter::once(end.block_id.clone()))
            .collect()
    }

    pub(in crate::overlays) fn format_selection_inside_callout(
        &self,
        snapshot: &PageSnapshot,
        layout: &FlowLayout,
    ) -> bool {
        let Some(root) = snapshot.root.as_ref() else {
            return false;
        };
        if self.editor.selection.is_some() {
            self.format_text_block_ids(snapshot, layout)
                .iter()
                .any(|id| outermost_callout_of(root, id, None).flatten().is_some())
        } else {
            self.editor
                .block_selection
                .iter()
                .any(|id| outermost_callout_of(root, id, None).flatten().is_some())
        }
    }

    pub(in crate::overlays) fn copy_markdown(
        &mut self,
        slice: Option<crate::clipboard::Slice>,
        cx: &mut Context<Self>,
    ) {
        if let Some(markdown) = slice
            .map(|slice| slice.to_markdown_with(&|r| Some(self.reference_markdown_link(r))))
            .filter(|text| !text.is_empty())
        {
            cx.write_to_clipboard(ui::ClipboardItem::new_string(markdown));
            self.show_timed_context_toast("Copied as Markdown", cx);
        }
    }

    pub(in crate::overlays) fn copy_page_block_link(
        &mut self,
        ids: &[String],
        cx: &mut Context<Self>,
    ) {
        if self.mode != crate::PlaygroundMode::Page || ids.is_empty() {
            return;
        }
        let Some(snapshot) = self.page_snapshot() else {
            return;
        };
        if ids.iter().any(|id| snapshot.block(id).is_none()) {
            return;
        }
        let url = self.page_block_url(&snapshot.doc_id, ids);
        cx.write_to_clipboard(ui::ClipboardItem::new_string(url));
        self.show_timed_context_toast("Copied link to clipboard", cx);
    }

    pub(in crate::overlays) fn run_equation_or_callout_conversion(
        &mut self,
        ids: &[String],
        command: SlashCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(());
        };
        let Some(root) = snapshot.root.as_ref() else {
            return Ok(());
        };
        let callout = command == SlashCommand::Callout;
        let mut plans = Vec::new();
        for id in ids {
            let Some((parent, slot)) = find_parent(root, id) else {
                continue;
            };
            let source = &parent.children[slot];
            if callout
                && ids.iter().any(|other| {
                    other != id
                        && snapshot.block(other).is_some_and(|ancestor| {
                            ancestor.walk().skip(1).any(|child| child.id == *id)
                        })
                })
            {
                continue;
            }
            let Some(text) = self.block_text(id) else {
                if callout {
                    return Ok(());
                }
                continue;
            };
            if callout {
                if !matches!(
                    parent.flavour.as_str(),
                    "affine:note"
                        | "affine:database"
                        | "affine:paragraph"
                        | "affine:list"
                        | "affine:edgeless-text"
                        | "affine:transcription"
                ) || outermost_callout_of(root, id, None).flatten().is_some()
                {
                    return Ok(());
                }
            } else if !matches!(
                parent.flavour.as_str(),
                "affine:note" | "affine:edgeless-text" | "affine:paragraph" | "affine:list"
            ) {
                continue;
            }
            let text = text.to_owned();
            let replacement = self.fresh_block_id();
            let paragraph = callout.then(|| self.fresh_block_id());
            plans.push((source, &parent.id, slot, replacement, paragraph, text));
        }
        if plans.is_empty() {
            return Ok(());
        }

        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let commit = page.structural_edit(now, |page| {
            for (source, parent, slot, replacement, paragraph, text) in &plans {
                if let Some(paragraph) = paragraph {
                    let (rich, _) = page.read_editable_text(&source.id)?;
                    page.add_block(
                        replacement,
                        command.block_spec(),
                        Some(parent),
                        Some(*slot as u64),
                        now,
                    )?;
                    page.add_block(
                        paragraph,
                        SlashCommand::Paragraph(
                            blocksuite_playground_doc::schema::ParagraphType::Text,
                        )
                        .block_spec(),
                        Some(replacement),
                        Some(0),
                        now,
                    )?;
                    if !rich.delta.is_empty() {
                        page.apply_text_delta(paragraph, "prop:text", &rich.delta, now)?;
                    }
                    for (index, child) in source.children.iter().enumerate() {
                        page.reparent_block(&child.id, &source.id, paragraph, index as u64, now)?;
                    }
                    page.delete_block_subtree(parent, &source.id, now)?;
                } else {
                    page.convert_block_flavour(
                        &source.id,
                        replacement,
                        BlockSpec::Latex {
                            latex: text.clone(),
                        },
                        now,
                    )?;
                }
            }
            Ok(())
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        self.editor.last_typing = None;
        if let Some(selection) = self.editor.selection.as_mut().filter(|_| callout) {
            for point in [&mut selection.anchor, &mut selection.focus] {
                if let Some(paragraph) = plans.iter().find_map(|(source, _, _, _, paragraph, _)| {
                    (source.id == point.block_id)
                        .then_some(paragraph.as_ref())
                        .flatten()
                }) {
                    point.block_id.clone_from(paragraph);
                }
            }
            self.did_edit(commit, None, window, cx);
        } else {
            self.did_edit(commit, None, window, cx);
            self.set_block_selection(
                plans
                    .into_iter()
                    .map(|(_, _, _, replacement, _, _)| replacement)
                    .collect(),
                false,
                window,
                cx,
            );
        }
        Ok(())
    }

    pub(crate) fn align_editor_selection(
        &mut self,
        align: BlockAlign,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if self.editor.selection.is_some() {
            self.format_selection(Some(align), None, window, cx)?;
        } else if !self.editor.block_selection.is_empty() {
            self.align_block_selection(align, window, cx)?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// Apply alignment to `Paragraph` and `List` blocks in `block_selection` when no text selection is active.
    pub(crate) fn align_block_selection(
        &mut self,
        align: BlockAlign,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let Some(layout) = self.flow_layout() else {
            return Ok(());
        };
        let ids: Vec<String> = self
            .editor
            .block_selection
            .iter()
            .filter(|id| {
                layout.block(id).is_some_and(|b| {
                    matches!(b.body.kind, FlowKind::Paragraph(_) | FlowKind::List(_))
                })
            })
            .cloned()
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = page.structural_edit(now, |page| {
            for id in &ids {
                page.set_block_prop(
                    id,
                    "prop:textAlign",
                    SessionValue::Any(Any::String(align.as_str().to_string())),
                    now,
                )?;
            }
            Ok(())
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        page.stop_capturing()?;
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        Ok(())
    }

    /// Create an empty child paragraph inside an empty `affine:callout` and focus the caret in it.
    pub(crate) fn focus_or_create_callout_child(
        &mut self,
        callout_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.page_readonly
            || (self.mode == crate::PlaygroundMode::Edgeless && self.edgeless_readonly)
        {
            return false;
        }
        let first_child = self
            .snapshot
            .as_ref()
            .and_then(|s| s.block(callout_id))
            .and_then(|n| n.children.first().map(|c| c.id.clone()));
        if let Some(child_id) = first_child {
            self.select_document_range(
                DocumentSelection::caret(DocPoint::new(&child_id, 0)),
                window,
                cx,
            );
            return true;
        }
        let new_id = self.fresh_block_id();
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let commit = self.page_mut().ok().and_then(|page| {
            let _ = page.stop_capturing();
            let c = page
                .add_block(
                    &new_id,
                    BlockSpec::Paragraph {
                        paragraph_type: blocksuite_playground_doc::schema::ParagraphType::Text,
                        text: String::new(),
                    },
                    Some(callout_id),
                    Some(0),
                    now,
                )
                .ok()
                .flatten();
            if c.is_some()
                && let Some(before) = before
            {
                let _ = page.set_undo_selection_snapshot(before);
            }
            let _ = page.stop_capturing();
            c
        });
        if commit.is_some() {
            self.did_edit(commit, None, window, cx);
            self.select_document_range(
                DocumentSelection::caret(DocPoint::new(&new_id, 0)),
                window,
                cx,
            );
            return true;
        }
        false
    }
}

impl PlaygroundView {
    /// Focus a trailing empty paragraph or append a new empty paragraph below the last block
    /// when the user clicks empty canvas space below the page's final block.
    pub(crate) fn handle_click_below_last_block(
        &mut self,
        last: &crate::block_flow::FlowBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page_readonly {
            return;
        }
        self.commit_active_preedit(window, cx);
        if matches!(last.body.kind, FlowKind::Paragraph(_)) && last.body.plain.is_empty() {
            self.select_document_range(
                DocumentSelection::caret(DocPoint::new(&last.block_id, 0)),
                window,
                cx,
            );
            window.request_virtual_keyboard();
            return;
        }
        let note_id = self.snapshot.as_ref().and_then(|snap| {
            let root = snap.root.as_ref()?;
            root.children
                .iter()
                .find(|c| c.is_page_visible_note() && c.walk().any(|n| n.id == last.block_id))
                .or_else(|| root.children.iter().find(|c| c.is_page_visible_note()))
                .map(|c| c.id.clone())
        });
        let Some(note_id) = note_id else {
            return;
        };
        let before = self.selection_snapshot();
        let new_id = self.fresh_block_id();
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            let _ = page.stop_capturing();
            let commit = page
                .add_block(
                    &new_id,
                    BlockSpec::Paragraph {
                        paragraph_type: blocksuite_playground_doc::schema::ParagraphType::Text,
                        text: String::new(),
                    },
                    Some(&note_id),
                    None,
                    now_ms,
                )
                .ok()
                .flatten();
            if commit.is_some()
                && let Some(before) = before
            {
                let _ = page.set_undo_selection_snapshot(before);
            }
            let _ = page.stop_capturing();
            commit
        });
        if commit.is_some() {
            self.did_edit(commit, None, window, cx);
            self.select_document_range(
                DocumentSelection::caret(DocPoint::new(&new_id, 0)),
                window,
                cx,
            );
            window.request_virtual_keyboard();
        }
    }
}
