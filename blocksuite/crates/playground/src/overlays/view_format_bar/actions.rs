//! `FormatToolbar` actions and trailing-canvas click handler.

use super::{Any, BlockAlign, BlockMenuAction, BlockSpec, Context, DocPoint, DocResult};
use super::{
    DocumentSelection, EquationTarget, FlowKind, FormatMoreAction, OverlayEvent, PlaygroundView,
    SelectedBlockText, SessionValue, TextAttributes, TextDeltaOp, TextInsert, Window,
    marks_in_range, slice_utf16, view_link_popup,
};
use blocksuite_editor::i18n::Key;

use blocksuite_playground_doc::read::PageSnapshot;

use crate::{
    block_flow::FlowLayout,
    editor_session::RangeBlocks,
    overlays::{SlashCommand, find_parent, outermost_callout_of},
};

impl PlaygroundView {
    /// Apply dual-field `Text` + `Link` edit: replaces display text (if modified on a single-block
    /// selection) and sets the `link` mark in one atomic undo step. A new link writes nothing
    /// when a peer changed the text or the links under the selection after the field opened.
    pub(crate) fn apply_link_with_display_text(
        &mut self,
        url: Option<String>,
        expected_prev_url: Option<String>,
        expected_prev_text: Option<String>,
        expected_page_text: Option<Vec<SelectedBlockText>>,
        display_text: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.is_editor_write_blocked() {
            return Ok(());
        }
        if let Some(expected) = expected_page_text {
            let live = self
                .editor
                .selection
                .clone()
                .zip(self.flow_layout())
                .and_then(|(selection, layout)| self.selected_page_text(&selection, &layout));
            if live.as_ref() != Some(&expected) {
                return Ok(());
            }
        }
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
        let Some(doc_text) = self
            .page()
            .and_then(|p| p.read_editable_rich_text(&block_id).ok())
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
        if self.is_block_write_blocked(&block_id) {
            return Ok(());
        }
        let from = selection.anchor.offset().min(selection.focus.offset());
        let to = selection.anchor.offset().max(selection.focus.offset());
        let initial = self
            .flow_layout()
            .and_then(|layout| self.single_block_selected_text(&selection, &layout))
            .unwrap_or_default();
        let prop_key = self.editable_prop_for_block(&block_id);
        let Some(doc_text) = self
            .page()
            .and_then(|p| p.read_editable_rich_text(&block_id).ok())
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
        if let Some(sel) = self.editor.selection.clone().filter(|sel| !sel.empty()) {
            // A text selection acts on its text (`Copy`, `Delete`) or on the whole top-level
            // blocks that it touches (`Duplicate`), as BlockSuite does.
            match mapped {
                BlockMenuAction::Copy => {
                    if let Some(slice) = self.clipboard_slice()
                        && self.write_clipboard_slice(&slice, cx) == 0
                    {
                        self.show_timed_context_toast(
                            Key::EditorCommonCopiedToClipboard.t(self.locale),
                            cx,
                        );
                    }
                }
                BlockMenuAction::Duplicate => {
                    let ids = self.format_selection_block_ids();
                    let Some(last) = ids.last().cloned() else {
                        return Ok(());
                    };
                    self.set_block_selection(ids, false, window, cx);
                    self.execute_block_menu_action(&last, mapped, window, cx)?;
                }
                BlockMenuAction::Delete => {
                    self.editor.preedit = None;
                    self.replace_selection(sel, "", window, cx)?;
                }
            }
            return Ok(());
        }
        if let Some(block_id) = self.editor.block_selection.first().cloned() {
            self.execute_block_menu_action(&block_id, mapped, window, cx)?;
        }
        Ok(())
    }

    /// Run a `Turn into` choice of the format toolbar on every block that the selection touches.
    pub(crate) fn run_format_turn_into(
        &mut self,
        command: SlashCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let ids = self.format_selection_block_ids();
        match command {
            SlashCommand::Equation | SlashCommand::Callout => {
                self.run_equation_or_callout_conversion(&ids, command, window, cx)
            }
            SlashCommand::Paragraph(_) | SlashCommand::List(_) | SlashCommand::Code
                if ids.len() > 1 =>
            {
                self.convert_blocks_by_ids(&ids, command, false, window, cx)
                    .map(drop)
            }
            _ => {
                let Some(block_id) = self
                    .editor
                    .selection
                    .as_ref()
                    .map(|sel| sel.focus.block_id.clone())
                    .or_else(|| self.editor.block_selection.first().cloned())
                else {
                    return Ok(());
                };
                self.run_slash_command(&block_id, command, false, window, cx)
            }
        }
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

    pub(crate) fn copy_markdown(
        &mut self,
        slice: Option<crate::clipboard::Slice>,
        cx: &mut Context<Self>,
    ) {
        let locale = self.locale;
        if let Some(markdown) = slice
            .map(|slice| {
                crate::clipboard::markdown::slice_to_markdown_with_mentions(
                    &slice,
                    &|r| Some(self.reference_markdown_link(r)),
                    &|uid| self.doc_directory().resolve_mention_user(uid),
                    locale,
                )
            })
            .filter(|text| !text.is_empty())
        {
            cx.write_to_clipboard(ui::ClipboardItem::new_string(markdown));
            self.show_timed_context_toast(Key::EditorCommonCopiedAsMarkdown.t(self.locale), cx);
        }
    }

    pub(crate) fn copy_page_block_link(&mut self, ids: &[String], cx: &mut Context<Self>) {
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
        self.show_timed_context_toast(Key::EditorCommonCopiedLinkToClipboard.t(self.locale), cx);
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
                    let rich = page.read_editable_rich_text(&source.id)?;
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
        let value = SessionValue::Any(Any::String(align.as_str().to_string()));
        let props: Vec<_> = ids
            .iter()
            .map(|id| (id.as_str(), "prop:textAlign", value.clone()))
            .collect();
        let commit = page.format_text_and_props(&props, &[], now)?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        page.stop_capturing()?;
        self.editor.last_typing = None;
        // Children can inherit the alignment, so the whole page needs a new layout.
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
        if self.active_mode_readonly() {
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
            self.restore_software_keyboard(window);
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
            self.restore_software_keyboard(window);
        }
    }
}

#[cfg(test)]
mod format_more_tests {
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{ListType, ParagraphType},
    };

    use crate::overlays::{
        FormatMoreAction, OverlayEvent, SlashCommand,
        tests::Session,
        view_slash_blocks::ime_menu_tests::{children, node, open_doc, plain, select, with},
    };

    const BLOCKS: &[(&str, &str, Option<&str>)] = &[
        ("p1", "Hello world", None),
        ("c1", "kid", Some("p1")),
        ("p2", "Second", None),
        ("p3", "Third", None),
    ];

    fn more(session: &Session, action: FormatMoreAction) {
        session.overlay(OverlayEvent::FormatMore(action));
        session.frame();
    }

    fn texts(session: &Session, ids: &[String]) -> Vec<String> {
        ids.iter()
            .map(|id| plain(session, id).unwrap_or_default())
            .collect()
    }

    #[test]
    fn more_delete_removes_selected_text_or_selected_blocks_in_one_undo_step() {
        type Case = (
            &'static str,
            fn(&Session),
            &'static [&'static str],
            &'static [&'static str],
        );
        let cases: [Case; 3] = [
            (
                "substring",
                |s| select(s, ("p1", 6), ("p1", 11)),
                &["Hello ", "Second", "Third"],
                &["kid"],
            ),
            (
                "across three paragraphs",
                |s| select(s, ("p1", 6), ("p3", 2)),
                &["Hello ird"],
                &[],
            ),
            (
                "block selection",
                |s| {
                    with(s, |view, window, cx| {
                        view.set_block_selection(vec!["p2".into(), "p3".into()], false, window, cx);
                    });
                },
                &["Hello world"],
                &["kid"],
            ),
        ];
        for (name, setup, note_texts, p1_children) in cases {
            let session = open_doc(BLOCKS, |_| {});
            setup(&session);
            more(&session, FormatMoreAction::Delete);
            assert_eq!(
                texts(&session, &children(&session, "n")),
                note_texts,
                "{name}"
            );
            assert_eq!(
                texts(&session, &children(&session, "p1")),
                p1_children,
                "{name}: children of the first paragraph"
            );
            session.undo();
            assert_eq!(
                texts(&session, &children(&session, "n")),
                ["Hello world", "Second", "Third"],
                "{name}: one undo restores the blocks"
            );
            assert_eq!(plain(&session, "c1").as_deref(), Some("kid"), "{name}");
        }
    }

    #[test]
    fn more_copy_writes_the_selected_substring_and_keeps_the_selection() {
        let session = open_doc(BLOCKS, |_| {});
        select(&session, ("p1", 6), ("p1", 11));
        let written = session.written();
        more(&session, FormatMoreAction::Copy);
        let clip = with(&session, |_, _, cx| cx.read_from_clipboard()).expect("clipboard");
        assert_eq!(clip.text().as_deref(), Some("world"));
        assert_eq!(session.written(), written);
        let selection = session.view(|view, _| {
            view.editor.selection.as_ref().map(|s| {
                (
                    s.anchor.block_id.clone(),
                    s.anchor.offset(),
                    s.focus.block_id.clone(),
                    s.focus.offset(),
                )
            })
        });
        assert_eq!(selection, Some(("p1".into(), 6, "p1".into(), 11)));
        assert_eq!(
            session.view(|view, _| view.overlays().context_toast_message().map(str::to_owned)),
            Some("Copied to clipboard".to_string())
        );
    }

    #[test]
    fn more_duplicate_copies_every_touched_block_after_the_last_in_one_undo_step() {
        let session = open_doc(BLOCKS, |_| {});
        select(&session, ("p1", 6), ("p2", 3));
        more(&session, FormatMoreAction::Duplicate);
        let note = children(&session, "n");
        assert_eq!(
            texts(&session, &note),
            ["Hello world", "Second", "Hello world", "Second", "Third"]
        );
        assert_eq!(&note[..2], ["p1", "p2"]);
        assert_eq!(texts(&session, &children(&session, &note[2])), ["kid"]);
        session.undo();
        assert_eq!(children(&session, "n"), ["p1", "p2", "p3"]);
    }

    #[test]
    fn turn_into_converts_every_paragraph_of_a_text_selection_in_one_undo_step() {
        let cases = [
            (
                SlashCommand::Paragraph(ParagraphType::H2),
                "affine:paragraph",
            ),
            (SlashCommand::List(ListType::Bulleted), "affine:list"),
            (SlashCommand::Code, "affine:code"),
        ];
        let blocks = &[
            ("p1", "One", None),
            ("p2", "Two", None),
            ("p3", "Three", None),
        ];
        for (command, flavour) in cases {
            let session = open_doc(blocks, |_| {});
            select(&session, ("p1", 1), ("p3", 2));
            session.overlay(OverlayEvent::FormatTurnInto(command));
            session.frame();
            let note = children(&session, "n");
            assert_eq!(
                texts(&session, &note),
                ["One", "Two", "Three"],
                "{command:?}"
            );
            for id in &note {
                let block = node(&session, id).expect("block");
                assert_eq!(block.flavour, flavour, "{command:?}");
                if flavour == "affine:paragraph" {
                    assert!(
                        matches!(
                            block.content,
                            BlockContent::Paragraph {
                                kind: ParagraphType::H2,
                                ..
                            }
                        ),
                        "{command:?}"
                    );
                }
            }
            session.undo();
            assert_eq!(children(&session, "n"), ["p1", "p2", "p3"], "{command:?}");
            for id in ["p1", "p2", "p3"] {
                assert!(
                    matches!(
                        node(&session, id).map(|b| b.content),
                        Some(BlockContent::Paragraph {
                            kind: ParagraphType::Text,
                            ..
                        })
                    ),
                    "{command:?}: one undo restores {id}"
                );
            }
        }
    }
}
