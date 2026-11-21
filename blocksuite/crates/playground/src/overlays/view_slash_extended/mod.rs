//! Extended desktop Slash `/` command executors (`Callout`, `InlineEquation`, `Align`,
//! `Style`, `Pdf`, `Embed`, `Date`, `DatabaseKanban`, `DatabaseCalendar`, `EdgelessFrame`,
//! `EdgelessMindMap`, `SurfaceRef`, and `Actions`: `MoveUp`/`MoveDown`/`Copy`/`Duplicate`/`Delete`).

use std::collections::BTreeMap;

use blocksuite_playground_doc::{
    DocError, DocResult,
    read::{BlockContent, BlockNode},
    schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType},
};
use serde_json::json;
use ui::{Context, Window};
use y_octo::{Any, SessionValue, TextAttributes, TextDeltaOp, TextInsert};

use crate::{
    PlaygroundView,
    editor_session::{DocPoint, DocumentSelection},
};

use super::*;

mod surface_ref;
#[cfg(test)]
mod tests;

use surface_ref::SurfaceRefSlash;

struct EmbedAnchor<'a> {
    block_id: &'a str,
    strip: Option<(u64, u64)>,
    remove_empty_block: bool,
}

fn kanban_database_spec() -> DatabaseSpec {
    DatabaseSpec {
        title: "Database".to_string(),
        columns: vec![DatabaseColumnSpec {
            id: "col-status".into(),
            column_type: "select".into(),
            name: "Status".into(),
            data: json!({
                "options": [
                    {"id": "opt-todo", "value": "To Do", "color": "var(--affine-tag-gray)"},
                    {"id": "opt-doing", "value": "In Progress", "color": "var(--affine-tag-blue)"},
                    {"id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)"}
                ]
            }),
        }],
        views: vec![DatabaseViewSpec {
            id: "view-kanban".into(),
            name: "Kanban View".into(),
            mode: "kanban".into(),
            raw: json!({
                "columns": [
                    {"id": "title", "hide": false},
                    {"id": "col-status", "hide": false}
                ],
                "filter": {"type": "group", "op": "and", "conditions": []},
                "groupBy": {"type": "groupBy", "columnId": "col-status", "name": "select"},
                "header": {"titleColumn": "title", "iconColumn": "type"}
            }),
        }],
        cells: BTreeMap::new(),
    }
}

fn calendar_database_spec() -> DatabaseSpec {
    DatabaseSpec {
        title: "Database".to_string(),
        columns: vec![DatabaseColumnSpec {
            id: "col-date".into(),
            column_type: "date".into(),
            name: "Date".into(),
            data: json!({}),
        }],
        views: vec![DatabaseViewSpec {
            id: "view-calendar".into(),
            name: "Calendar View".into(),
            mode: "calendar".into(),
            raw: json!({
                "columns": [
                    {"id": "title", "hide": false},
                    {"id": "col-date", "hide": false}
                ],
                "filter": {"type": "group", "op": "and", "conditions": []},
                "date": {"startColumnId": "col-date"},
                "header": {"titleColumn": "title", "iconColumn": "type"}
            }),
        }],
        cells: BTreeMap::new(),
    }
}

fn block_is_empty_after_strip(node: &BlockNode, strip: Option<(u64, u64)>) -> bool {
    node.children.is_empty()
        && match &node.content {
            // `insertSurfaceRefBlockCommand` removes any block whose text is empty.
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                let total = text.plain.encode_utf16().count() as u64;
                let stripped = strip.map_or(0, |(_, len)| len);
                total <= stripped
            }
            _ => false,
        }
}

impl PlaygroundView {
    fn strip_slash_trigger(
        &mut self,
        block_id: &str,
        strip: Option<(u64, u64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let Some((slash, len)) = strip else {
            return Ok(());
        };
        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = page.remove_text(block_id, "prop:text", slash, len, now)?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        page.stop_capturing()?;
        self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(block_id, slash)));
        self.editor.last_typing = None;
        self.did_edit(commit, Some(block_id), window, cx);
        Ok(())
    }

    /// Execute an extended Slash command as a single undoable step.
    pub(super) fn run_extended_slash_command(
        &mut self,
        block_id: &str,
        command: SlashCommand,
        typed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let readonly = (self.mode == crate::PlaygroundMode::Page && self.page_readonly)
            || (self.mode == crate::PlaygroundMode::Edgeless && self.edgeless_readonly);
        if readonly && command != SlashCommand::Copy {
            return Ok(());
        }
        let snapshot = self
            .snapshot
            .clone()
            .ok_or_else(|| DocError::InvalidState("missing page".into()))?;
        let (parent, slot) = snapshot
            .root
            .as_ref()
            .and_then(|root| find_parent(root, block_id))
            .ok_or_else(|| DocError::BlockNotFound(block_id.to_string()))?;
        let node = &parent.children[slot];
        let parent_id = parent.id.as_str();

        let trigger = self.editor.slash_trigger.take();
        let strip = if typed {
            let found = trigger
                .filter(|(trigger, _)| trigger == block_id)
                .and_then(|(_, position)| self.typed_slash(block_id, &position));
            let Some((slash, caret, _)) = found else {
                return Ok(());
            };
            Some((slash, caret - slash))
        } else {
            None
        };
        let offset = strip.map(|(slash, _)| slash).unwrap_or_else(|| {
            self.editor
                .selection
                .as_ref()
                .filter(|s| s.focus.block_id == block_id)
                .map_or(0, |s| s.focus.offset())
        });
        let remaining_empty = block_is_empty_after_strip(node, strip);

        match command {
            // `0.27.5` `calloutSlashMenuConfig` adds the callout after the block and keeps the
            // block, even when it has no text left.
            SlashCommand::Callout => {
                let callout_id = self.fresh_block_id();
                let child_id = self.fresh_block_id();
                let before = self.selection_snapshot();
                let now = self.now_ms(cx) as u64;
                let page = self.page_mut()?;
                let commit = page.structural_edit(now, |page| {
                    if let Some((slash, len)) = strip {
                        page.remove_text(block_id, "prop:text", slash, len, now)?;
                    }
                    page.add_block(
                        &callout_id,
                        BlockSpec::Callout {
                            icon: "\u{1F4A1}".to_string(),
                            background_color: None,
                        },
                        Some(parent_id),
                        Some(slot as u64 + 1),
                        now,
                    )?;
                    page.add_block(
                        &child_id,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: String::new(),
                        },
                        Some(&callout_id),
                        Some(0),
                        now,
                    )?;
                    Ok(())
                })?;
                if commit.is_some()
                    && let Some(before) = before
                {
                    page.set_undo_selection_snapshot(before)?;
                }
                self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(&child_id, 0)));
                self.editor.last_typing = None;
                self.did_edit(commit, None, window, cx);
                Ok(())
            }
            SlashCommand::InlineEquation => {
                let now = self.now_ms(cx) as u64;
                let before = self.selection_snapshot();
                let delete_len = strip.map_or(0, |(_, len)| len);
                let mut delta = Vec::new();
                if offset > 0 {
                    delta.push(TextDeltaOp::Retain {
                        retain: offset,
                        format: None,
                    });
                }
                if delete_len > 0 {
                    delta.push(TextDeltaOp::Delete { delete: delete_len });
                }
                delta.push(TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(TextAttributes::from([(
                        "latex".to_string(),
                        Any::String(String::new()),
                    )])),
                });
                let page = self.page_mut()?;
                page.stop_capturing()?;
                let commit = page.apply_text_delta(block_id, "prop:text", &delta, now)?;
                if commit.is_some()
                    && let Some(before) = before
                {
                    page.set_undo_selection_snapshot(before)?;
                }
                self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(
                    block_id,
                    offset + 1,
                )));
                self.editor.last_typing = None;
                self.did_edit(commit, Some(block_id), window, cx);
                self.dispatch_overlay(
                    OverlayEvent::OpenEquationEditor {
                        target: EquationTarget::Inline {
                            block_id: block_id.to_string(),
                            utf16_offset: offset,
                        },
                        initial: String::new(),
                    },
                    window,
                    cx,
                );
                Ok(())
            }
            SlashCommand::Align(align) => {
                let before = self.selection_snapshot();
                let now = self.now_ms(cx) as u64;
                let page = self.page_mut()?;
                let commit = page.structural_edit(now, |page| {
                    if let Some((slash, len)) = strip {
                        page.remove_text(block_id, "prop:text", slash, len, now)?;
                    }
                    page.set_block_prop(
                        block_id,
                        "prop:textAlign",
                        SessionValue::Any(Any::String(align.as_str().to_string())),
                        now,
                    )?;
                    Ok(())
                })?;
                if commit.is_some()
                    && let Some(before) = before
                {
                    page.set_undo_selection_snapshot(before)?;
                }
                self.editor.selection =
                    Some(DocumentSelection::caret(DocPoint::new(block_id, offset)));
                self.editor.last_typing = None;
                self.did_edit(commit, None, window, cx);
                Ok(())
            }
            SlashCommand::Style(mark) => {
                self.strip_slash_trigger(block_id, strip, window, cx)?;
                self.format_mark(mark, window, cx)
            }
            SlashCommand::Embed(SlashEmbedKind::Iframe) => {
                let iframe_id = self.insert_embed_at(
                    EmbedAnchor {
                        block_id,
                        strip,
                        remove_empty_block: remaining_empty,
                    },
                    SlashEmbedKind::Iframe,
                    String::new(),
                    window,
                    cx,
                )?;
                self.focus_iframe_url_prompt(iframe_id, window, cx);
                Ok(())
            }
            SlashCommand::Embed(kind) => {
                self.strip_slash_trigger(block_id, strip, window, cx)?;
                let now_ms = self.now_ms(cx);
                self.overlays.open_embed_prompt_with(
                    block_id.to_string(),
                    kind,
                    remaining_empty,
                    now_ms,
                );
                cx.notify();
                Ok(())
            }
            SlashCommand::Date(kind) => {
                let (utc_ms, tz_offset_min) = self.local_calendar_now(cx);
                let formatted = format_slash_date(utc_ms, tz_offset_min, kind);
                let inserted_len = formatted.encode_utf16().count() as u64;
                let delete_len = strip.map_or(0, |(_, len)| len);
                let mut delta = Vec::new();
                if offset > 0 {
                    delta.push(TextDeltaOp::Retain {
                        retain: offset,
                        format: None,
                    });
                }
                if delete_len > 0 {
                    delta.push(TextDeltaOp::Delete { delete: delete_len });
                }
                delta.push(TextDeltaOp::Insert {
                    insert: TextInsert::Text(formatted),
                    format: None,
                });
                let now = self.now_ms(cx) as u64;
                let before = self.selection_snapshot();
                let page = self.page_mut()?;
                page.stop_capturing()?;
                let commit = page.apply_text_delta(block_id, "prop:text", &delta, now)?;
                if commit.is_some()
                    && let Some(before) = before
                {
                    page.set_undo_selection_snapshot(before)?;
                }
                self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(
                    block_id,
                    offset + inserted_len,
                )));
                self.editor.last_typing = None;
                self.did_edit(commit, Some(block_id), window, cx);
                Ok(())
            }
            SlashCommand::DatabaseKanban | SlashCommand::DatabaseCalendar => {
                if self.database_readonly {
                    self.show_database_readonly_toast_once(cx);
                    return Ok(());
                }
                let db_id = self.fresh_block_id();
                let row_id = self.fresh_block_id();
                let spec = if command == SlashCommand::DatabaseKanban {
                    BlockSpec::Database(kanban_database_spec())
                } else {
                    BlockSpec::Database(calendar_database_spec())
                };
                let before = self.selection_snapshot();
                let now = self.now_ms(cx) as u64;
                let page = self.page_mut()?;
                let commit = page.structural_edit(now, |page| {
                    if let Some((slash, len)) = strip {
                        page.remove_text(block_id, "prop:text", slash, len, now)?;
                    }
                    page.add_block(&db_id, spec, Some(parent_id), Some(slot as u64 + 1), now)?;
                    page.add_block(
                        &row_id,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: String::new(),
                        },
                        Some(&db_id),
                        Some(0),
                        now,
                    )?;
                    if remaining_empty {
                        page.delete_block_subtree(parent_id, block_id, now)?;
                    }
                    Ok(())
                })?;
                if commit.is_some()
                    && let Some(before) = before
                {
                    page.set_undo_selection_snapshot(before)?;
                }
                if remaining_empty {
                    self.editor.selection = None;
                }
                self.editor.last_typing = None;
                self.did_edit(commit, None, window, cx);
                Ok(())
            }
            SlashCommand::EdgelessFrame
            | SlashCommand::EdgelessMindMap
            | SlashCommand::SurfaceRef(_) => self.insert_surface_ref_slash(
                SurfaceRefSlash {
                    command,
                    block_id,
                    parent_id,
                    slot,
                    strip,
                    remaining_empty,
                },
                &snapshot,
                window,
                cx,
            ),
            SlashCommand::MoveUp | SlashCommand::MoveDown => {
                let ids = self.resolve_multi_drag_ids(block_id);
                let preserve_caret = self.editor.block_selection.is_empty();
                let strip_arg = strip.map(|(s, len)| (block_id, s, len));
                let _ = self.move_blocks_by_ids_with_strip(
                    &ids,
                    preserve_caret,
                    command == SlashCommand::MoveUp,
                    strip_arg,
                    window,
                    cx,
                )?;
                Ok(())
            }
            SlashCommand::Duplicate => {
                let ids = self.resolve_multi_drag_ids(block_id);
                let anchor_id = ids.last().map(String::as_str).unwrap_or(block_id);
                let Some(root) = snapshot.root.as_ref() else {
                    return Ok(());
                };
                let Some((dup_parent, dup_slot)) = find_parent(root, anchor_id) else {
                    return Ok(());
                };
                let insert_slot = blocksuite_playground_doc::read::slot_after_collapsed_heading(
                    dup_parent, dup_slot,
                );
                if let Some(slice) = self.slice_for_block_ids(&ids) {
                    let strip_arg = strip.map(|(s, len)| (block_id, s, len));
                    self.duplicate_slice_after_block_with_strip(
                        &dup_parent.id,
                        insert_slot,
                        &slice,
                        strip_arg,
                        window,
                        cx,
                    )?;
                    if let Some((slash, _)) = strip {
                        self.editor.selection =
                            Some(DocumentSelection::caret(DocPoint::new(block_id, slash)));
                    }
                }
                Ok(())
            }
            SlashCommand::Copy | SlashCommand::Delete => {
                if command == SlashCommand::Copy && !readonly {
                    self.strip_slash_trigger(block_id, strip, window, cx)?;
                }
                let action = if command == SlashCommand::Copy {
                    BlockMenuAction::Copy
                } else {
                    BlockMenuAction::Delete
                };
                self.execute_block_menu_action(block_id, action, window, cx)
            }
            _ => Ok(()),
        }
    }

    pub(in crate::overlays) fn focus_iframe_url_prompt(
        &mut self,
        block_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlays.bookmark_prompt().is_some_and(|prompt| {
            prompt.block_id == block_id && matches!(prompt.kind, BookmarkPromptKind::IframeUrl)
        }) {
            return;
        }
        let now_ms = self.now_ms(cx);
        self.overlays.open_iframe_url_prompt(block_id, now_ms);
        self.editor.reveal = true;
        self.keyboard_toolbar_dismissed = false;
        self.editor_focus.focus(window, cx);
        window.request_virtual_keyboard();
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
    }

    /// Insert a validated external embed block (`iframe`/`youtube`/`github`/`figma`/`loom`)
    /// below `block_id` as one undoable step.
    pub(super) fn insert_embed_after_block(
        &mut self,
        block_id: &str,
        kind: SlashEmbedKind,
        url: String,
        remove_empty_block: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if (self.mode == crate::PlaygroundMode::Page && self.page_readonly)
            || (self.mode == crate::PlaygroundMode::Edgeless && self.edgeless_readonly)
        {
            return Ok(());
        }
        self.insert_embed_at(
            EmbedAnchor {
                block_id,
                strip: None,
                remove_empty_block,
            },
            kind,
            url,
            window,
            cx,
        )?;
        Ok(())
    }

    fn insert_embed_at(
        &mut self,
        anchor: EmbedAnchor<'_>,
        kind: SlashEmbedKind,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<String> {
        let EmbedAnchor {
            block_id,
            strip,
            remove_empty_block,
        } = anchor;
        let snapshot = self
            .snapshot
            .clone()
            .ok_or_else(|| DocError::InvalidState("missing page".into()))?;
        let (parent, slot) = snapshot
            .root
            .as_ref()
            .and_then(|root| find_parent(root, block_id))
            .ok_or_else(|| DocError::BlockNotFound(block_id.to_string()))?;
        let parent_id = parent.id.as_str();
        let fresh = self.fresh_block_id();
        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let commit = page.structural_edit(now, |page| {
            page.add_block(
                &fresh,
                BlockSpec::ExternalEmbed {
                    kind: kind.to_external_embed_kind(),
                    url,
                    title: None,
                    description: None,
                    html: None,
                    caption: String::new(),
                },
                Some(parent_id),
                Some(slot as u64 + 1),
                now,
            )?;
            if remove_empty_block {
                page.delete_block_subtree(parent_id, block_id, now)?;
            } else if let Some((offset, len)) = strip {
                page.remove_text(block_id, "prop:text", offset, len, now)?;
            }
            Ok(())
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        if remove_empty_block {
            self.editor.selection = None;
        } else if let Some((offset, _)) = strip {
            self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(block_id, offset)));
        }
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        Ok(fresh)
    }
}
