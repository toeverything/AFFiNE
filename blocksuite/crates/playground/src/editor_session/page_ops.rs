//! Batch block conversion, `Mod+Enter`, `PageUp/PageDown`,
//! and selection bracket/backtick wrapping for `PlaygroundView`.

use std::collections::{HashMap, HashSet};

use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, BlockNode, slot_after_collapsed_heading},
    schema::ParagraphType,
};
use ui::{Context, Window};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use super::block_selection::SnapshotParentIndex;
use super::*;
use crate::overlays::SlashCommand;

pub(super) use super::indent::nests;
#[cfg(test)]
use super::indent::{can_indent_run_into, plan_dedent_to_note, top_level_block_ids};

fn bracket_pair_close(open: &str) -> Option<&'static str> {
    match open {
        "(" => Some(")"),
        "[" => Some("]"),
        "{" => Some("}"),
        "\"" => Some("\""),
        "'" => Some("'"),
        "（" => Some("）"),
        "【" => Some("】"),
        "《" => Some("》"),
        "“" => Some("”"),
        "‘" => Some("’"),
        _ => None,
    }
}

impl PlaygroundView {
    /// Remove deleted/missing block IDs from `flow.local_collapsed` after a structural refresh.
    pub(super) fn prune_local_collapsed(&mut self) {
        let before = self.flow.local_collapsed.len();
        if before == 0 {
            return;
        }
        let Some(snap) = self.snapshot.as_ref() else {
            return;
        };
        let collapsed = &mut self.flow.local_collapsed;
        if before == 1 {
            collapsed.retain(|id| snap.block(id).is_some());
        } else {
            let mut live = HashSet::new();
            let nodes = snap
                .root
                .iter()
                .chain(&snap.detached)
                .flat_map(BlockNode::walk);
            for node in nodes {
                if collapsed.contains(&node.id) {
                    live.insert(node.id.as_str());
                    if live.len() == before {
                        break;
                    }
                }
            }
            collapsed.retain(|id| live.contains(id.as_str()));
        }
        if collapsed.len() != before {
            self.env_rev = self.env_rev.wrapping_add(1);
        }
    }

    /// Collect all content block IDs inside the active `ContentScope` in document pre-order,
    /// including blocks hidden under collapsed headings or toggles.
    pub(super) fn all_scope_block_ids(&self) -> Vec<String> {
        let Some(snapshot) = self.page_snapshot() else {
            return Vec::new();
        };
        let Some(root) = snapshot.root.as_ref() else {
            return Vec::new();
        };
        let scope = self.active_content_scope();
        let is_page = matches!(scope, ContentScope::Page);
        let mut out = Vec::new();
        fn collect(node: &BlockNode, is_page: bool, out: &mut Vec<String>) {
            if is_page && node.is_edgeless_only() {
                return;
            }
            out.push(node.id.clone());
            for child in &node.children {
                collect(child, is_page, out);
            }
        }
        for child in scope.content_roots(root) {
            collect(child, is_page, &mut out);
        }
        out
    }

    /// Batch-convert all convertible text blocks in `block_selection` in a single atomic undo step.
    pub(crate) fn convert_selected_blocks(
        &mut self,
        command: SlashCommand,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        let ids = self.editor.block_selection.clone();
        self.convert_blocks_by_ids(&ids, command, true, w, cx)
    }

    pub(crate) fn convert_blocks_by_ids(
        &mut self,
        target_ids: &[String],
        command: SlashCommand,
        remap_selection: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if self.mode == crate::PlaygroundMode::Page && self.page_readonly {
            return Ok(false);
        }
        if target_ids.is_empty() {
            return Ok(false);
        }
        if command == SlashCommand::Divider {
            if let Some(last_id) = target_ids.last().cloned() {
                if remap_selection {
                    self.clear_block_selection_fields();
                }
                self.run_slash_command(&last_id, command, false, w, cx)?;
                return Ok(true);
            }
            return Ok(false);
        }
        if matches!(command, SlashCommand::NewDoc | SlashCommand::LinkedDoc) {
            return Ok(false);
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(false);
        };
        let target_flavour = command.block_spec().flavour();
        let mut ops: Vec<(String, String, bool)> = Vec::new();
        let mut push_node = |id: &String, flavour: &str| {
            if !matches!(flavour, "affine:paragraph" | "affine:list" | "affine:code") {
                return;
            }
            let same = flavour == target_flavour;
            let replacement = if same {
                id.clone()
            } else {
                self.fresh_block_id()
            };
            ops.push((id.clone(), replacement, same));
        };
        if let [id] = target_ids {
            if let Some(node) = snapshot.block(id) {
                push_node(id, &node.flavour);
            }
        } else {
            let index = SnapshotParentIndex::new(&snapshot);
            for id in target_ids {
                if let Some(node) = index.block(id) {
                    push_node(id, &node.flavour);
                }
            }
        }
        if ops.is_empty() {
            return Ok(false);
        }
        let splice = match (target_ids, ops.as_slice()) {
            ([_], [(old, new, true)]) if old == new => {
                self.paragraph_kind_splice_candidate(&snapshot, &command.block_spec(), || {
                    parent_of(&snapshot, old)
                })
            }
            _ => None,
        };
        drop(snapshot);
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let commit = if let [(old_id, new_id, true)] = ops.as_slice() {
            page.convert_block_flavour(old_id, new_id, command.block_spec(), now)?
        } else {
            page.stop_capturing()?;
            page.structural_edit(now, |page| {
                for (old_id, new_id, _) in &ops {
                    page.convert_block_flavour(old_id, new_id, command.block_spec(), now)?;
                }
                Ok(())
            })?
        };
        // The first op of an ID wins, as a front-to-back search would.
        let renamed: HashMap<&str, &str> = (ops.iter().rev())
            .map(|(old, new, _)| (old.as_str(), new.as_str()))
            .collect();
        let remap = |id: &str| -> String { renamed.get(id).copied().unwrap_or(id).to_owned() };
        if remap_selection {
            self.editor.block_selection = self
                .editor
                .block_selection
                .iter()
                .map(|id| remap(id))
                .collect();
            self.editor.block_selection_anchor =
                self.editor.block_selection_anchor.as_deref().map(remap);
            self.editor.block_selection_focus =
                self.editor.block_selection_focus.as_deref().map(remap);
        } else if self.editor.block_selection.len() <= 1 {
            self.clear_block_selection_fields();
        } else {
            self.editor.block_selection = self
                .editor
                .block_selection
                .iter()
                .map(|id| remap(id))
                .collect();
            self.editor.block_selection_anchor =
                self.editor.block_selection_anchor.as_deref().map(remap);
            self.editor.block_selection_focus =
                self.editor.block_selection_focus.as_deref().map(remap);
        }
        if let Some(sel) = self.editor.selection.as_mut() {
            sel.anchor.block_id = remap(&sel.anchor.block_id);
            sel.focus.block_id = remap(&sel.focus.block_id);
        }
        self.editor.last_typing = None;
        let committed = commit.is_some();
        self.did_edit(commit, None, w, cx);
        self.arm_paragraph_kind_splice(splice, committed);
        Ok(true)
    }

    /// `Cmd/Ctrl+Enter` (`Mod-Enter`): exit code block or insert a new empty paragraph below
    /// without splitting the current block's text (or insert a newline in a Quote block).
    pub(super) fn handle_mod_enter(&mut self, w: &mut Window, cx: &mut Context<Self>) -> DocResult {
        if self.mode == crate::PlaygroundMode::Page && self.page_readonly {
            return Ok(());
        }
        let Some(sel) = self.editor.selection.clone() else {
            return Ok(());
        };
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(());
        };
        let scope = self.active_content_scope();
        let Some((start, ..)) = sel.in_document(&snapshot, &scope) else {
            return Ok(());
        };
        let id = start.block_id.clone();
        let Some(node) = snapshot.block(&id) else {
            return Ok(());
        };
        // BlockSuite binds `Mod-Enter` of a list item to the same `splitListCommand` as `Enter`.
        if matches!(node.content, BlockContent::List { .. }) {
            return self.edit_key("enter", false, w, cx);
        }
        if matches!(
            node.content,
            BlockContent::Paragraph {
                kind: ParagraphType::Quote,
                ..
            }
        ) {
            return self.replace_selection(sel, "\n", w, cx);
        }
        let (parent_id, insert_slot) = if matches!(node.content, BlockContent::Page { .. }) {
            let Some(note) = node.children.iter().find(|n| n.is_page_visible_note()) else {
                return Ok(());
            };
            (note.id.clone(), 0usize)
        } else {
            let Some((parent, slot)) = parent_of(&snapshot, &id) else {
                return Ok(());
            };
            (
                parent.id.clone(),
                slot_after_collapsed_heading(parent, slot),
            )
        };
        let new_id = self.fresh_block_id();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let before = sel.snapshot(page)?;
        page.stop_capturing()?;
        let commit = page.add_block(
            &new_id,
            paragraph(),
            Some(&parent_id),
            Some(insert_slot as u64),
            now,
        )?;
        if commit.is_some() {
            self.page_mut()?.set_undo_selection_snapshot(before)?;
        }
        self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(new_id, 0)));
        self.editor.last_typing = None;
        self.did_edit(commit, None, w, cx);
        Ok(())
    }

    /// `PageUp` / `PageDown` (with optional `Shift` selection extension).
    pub(super) fn navigate_page(
        &mut self,
        up: bool,
        shift: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (_, canvas_size) = self.canvas_rect(w);
        let layout = if self.mode == crate::PlaygroundMode::Page {
            let width = self
                .current_page_geometry(f32::from(canvas_size.width))
                .column_width;
            self.ensure_layout(width, w)
        } else {
            self.flow_layout()
        };
        let Some(layout) = layout else {
            return;
        };
        let viewport_h = f32::from(canvas_size.height).max(60.0);
        let step = (viewport_h * 0.85).max(40.0);
        let max_scroll = (layout.height - viewport_h).max(0.0);
        let delta = if up { -step } else { step };

        let Some(sel) = self.editor.selection.clone() else {
            self.scroll_y = (self.scroll_y + delta).clamp(0.0, max_scroll).round();
            cx.notify();
            return;
        };
        let Some(block) = layout.block(&sel.focus.block_id) else {
            return;
        };
        let Some(rect) = block.caret_rect(sel.focus.caret) else {
            return;
        };
        let is_title = matches!(block.body.kind, block_flow::FlowKind::Title);
        let x = self.editor.goal_x.unwrap_or(rect.x);
        let target_y = (rect.y + delta).max(0.0);
        let candidates: Vec<&crate::block_flow::FlowBlock> = layout
            .blocks
            .iter()
            .filter(|b| {
                b.editable()
                    && if shift {
                        matches!(b.body.kind, block_flow::FlowKind::Title) == is_title
                    } else {
                        !matches!(b.body.kind, block_flow::FlowKind::Title) || is_title
                    }
            })
            .collect();
        let (Some(&first), Some(&last)) = (candidates.first(), candidates.last()) else {
            return;
        };
        let next_point = if up && target_y <= first.y {
            DocPoint::new(&first.block_id, 0)
        } else if !up && target_y >= last.rect().bottom() {
            let len = self
                .block_text(&last.block_id)
                .map_or(0, |s| s.encode_utf16().count() as u64);
            DocPoint::new(&last.block_id, len)
        } else {
            let dist = |blk: &crate::block_flow::FlowBlock| {
                let r = blk.rect();
                if target_y < r.y {
                    r.y - target_y
                } else if target_y > r.bottom() {
                    target_y - r.bottom()
                } else {
                    0.0
                }
            };
            let target = candidates[1..].iter().copied().fold(first, |best, blk| {
                if dist(blk).total_cmp(&dist(best)).is_lt() {
                    blk
                } else {
                    best
                }
            });
            let clamped_y =
                target_y.clamp(target.y + 1.0, (target.rect().bottom() - 1.0).max(target.y));
            match target.hit_text(x, clamped_y) {
                Some(caret) => DocPoint {
                    block_id: target.block_id.clone(),
                    caret,
                },
                None => DocPoint::new(&target.block_id, 0),
            }
        };
        self.scroll_y = (self.scroll_y + delta).clamp(0.0, max_scroll).round();
        let next_sel = if shift {
            DocumentSelection {
                anchor: sel.anchor,
                focus: next_point,
            }
        } else {
            DocumentSelection::caret(next_point)
        };
        self.change_selection(next_sel, w, cx);
        self.editor.goal_x = Some(x);
    }

    /// Wrap a non-empty single-block text selection when typing `` ` `` (inline code mark)
    /// or an opening bracket/quote (`(`, `[`, `{`, `"`, `'`, `（`, `【`, ...), keeping the
    /// inner text selected in one atomic undo step (BlockSuite `bracket.ts:46-124` parity).
    pub(super) fn try_wrap_selection(
        &mut self,
        sel: &DocumentSelection,
        text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if sel.empty() || sel.anchor.block_id != sel.focus.block_id {
            return Ok(false);
        }
        let (start, end) = (&sel.anchor, &sel.focus);
        let backward = start.offset() > end.offset();
        let (start, end) = if backward { (end, start) } else { (start, end) };
        let Some(snapshot) = self.page_snapshot() else {
            return Ok(false);
        };
        let Some(node) = snapshot.block(&start.block_id) else {
            return Ok(false);
        };
        let in_row = in_database(snapshot, &start.block_id);
        let code = match node.content {
            BlockContent::Code { .. } => true,
            BlockContent::Paragraph { .. } | BlockContent::List { .. } if !in_row => false,
            _ => return Ok(false),
        };
        let id = start.block_id.clone();
        let from = start.offset();
        let to = end.offset();
        let len = to.saturating_sub(from);
        if len == 0 {
            return Ok(false);
        }
        let now = self.now_ms(cx) as u64;

        if text == "`" && !code {
            let page = self.page_mut()?;
            let before = sel.snapshot(page)?;
            page.stop_capturing()?;
            let commit = page.format_text(
                &id,
                "prop:text",
                from,
                len,
                TextAttributes::from([("code".to_owned(), Any::True)]),
                now,
            )?;
            if commit.is_some() {
                page.set_undo_selection_snapshot(before)?;
            }
            self.editor.selection = Some(sel.clone());
            self.editor.last_typing = None;
            self.editor.preedit = None;
            self.did_edit(commit, Some(&id), w, cx);
            return Ok(true);
        }

        let Some(close) = bracket_pair_close(text) else {
            return Ok(false);
        };
        let mut delta = Vec::with_capacity(4);
        if from > 0 {
            delta.push(TextDeltaOp::Retain {
                retain: from,
                format: None,
            });
        }
        delta.push(TextDeltaOp::Insert {
            insert: TextInsert::Text(text.into()),
            format: None,
        });
        delta.push(TextDeltaOp::Retain {
            retain: len,
            format: None,
        });
        delta.push(TextDeltaOp::Insert {
            insert: TextInsert::Text(close.into()),
            format: None,
        });
        let page = self.page_mut()?;
        let before = sel.snapshot(page)?;
        page.stop_capturing()?;
        let commit = page.apply_text_delta(&id, "prop:text", &delta, now)?;
        if commit.is_some() {
            page.set_undo_selection_snapshot(before)?;
        }
        let open_len = text.encode_utf16().count() as u64;
        let new_start = DocPoint::new(&id, from + open_len);
        let new_end = DocPoint::new(&id, to + open_len);
        self.editor.selection = Some(if backward {
            DocumentSelection {
                anchor: new_end,
                focus: new_start,
            }
        } else {
            DocumentSelection {
                anchor: new_start,
                focus: new_end,
            }
        });
        self.editor.last_typing = None;
        self.editor.preedit = None;
        self.did_edit(commit, Some(&id), w, cx);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use blocksuite_playground_doc::{
        read::PageSnapshot,
        schema::{BlockSpec, ListType, ParagraphType},
    };
    use ui::{AppContext, EntityInputHandler, KeyDownEvent, Keystroke, Modifiers};
    use y_octo::SessionValue;

    fn key_event(key: &str, modifiers: Modifiers) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers,
                key: key.to_string(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    fn with_seeded_view(
        seed: impl FnOnce(&mut blocksuite_playground_doc::session::PageDocSession, &str),
        check: impl FnOnce(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>),
    ) {
        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let page = view.page_mut().unwrap();
                let snap = page.read_page_snapshot().unwrap();
                let root = snap.root.as_ref().unwrap();
                let note_id = root
                    .children
                    .iter()
                    .find(|c| c.is_page_visible_note())
                    .unwrap()
                    .id
                    .clone();
                let existing: Vec<String> = root
                    .children
                    .iter()
                    .find(|c| c.id == note_id)
                    .unwrap()
                    .children
                    .iter()
                    .map(|c| c.id.clone())
                    .collect();
                let mut t = 1000u64;
                for cid in existing {
                    t += 1;
                    let _ = page.delete_block_subtree(&note_id, &cid, t);
                }
                seed(page, &note_id);
                page.stop_capturing().unwrap();
                view.refresh_document();
                cx.notify();
            })
            .unwrap();
        });
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, check).unwrap();
        });
        hw.request_frame();
    }

    #[test]
    fn tab_single_block_expands_parent_and_undo_restores_document_and_selection() {
        with_seeded_view(
            |page, note| {
                page.add_block(
                    "target",
                    BlockSpec::List {
                        list_type: ListType::Toggle,
                        text: "Toggle".into(),
                        checked: false,
                        order: None,
                    },
                    Some(note),
                    None,
                    2000,
                )
                .unwrap();
                for (id, parent) in [("hidden", "target"), ("moving", note)] {
                    page.add_block(
                        id,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Paragraph".into(),
                        },
                        Some(parent),
                        None,
                        2001,
                    )
                    .unwrap();
                }
                page.set_block_prop(
                    "target",
                    "prop:collapsed",
                    SessionValue::Any(Any::True),
                    2002,
                )
                .unwrap();
            },
            |view, w, cx| {
                let _ = view.page_mut().unwrap().inner_mut();
                view.flow.local_collapsed.insert("target".into());
                let caret = DocPoint::new("moving", 2);
                view.change_selection(DocumentSelection::caret(caret.clone()), w, cx);
                view.editor_key_down(&key_event("tab", Modifiers::default()), w, cx);
                assert!(!view.page().unwrap().has_validation_shadow());
                assert!(!view.flow.local_collapsed.contains("target"));
                let snapshot = view.page_snapshot().unwrap();
                assert_eq!(parent_of(snapshot, "moving").unwrap().0.id, "target");
                assert!(matches!(
                    snapshot.block("target").unwrap().content,
                    BlockContent::List {
                        collapsed: false,
                        ..
                    }
                ));
                assert_eq!(view.document_selection().unwrap().focus, caret);

                view.editor_key_down(
                    &key_event(
                        "tab",
                        Modifiers {
                            shift: true,
                            ..Default::default()
                        },
                    ),
                    w,
                    cx,
                );
                assert!(!view.page().unwrap().has_validation_shadow());
                assert_ne!(
                    parent_of(view.page_snapshot().unwrap(), "moving")
                        .unwrap()
                        .0
                        .id,
                    "target"
                );
                view.history(false, w, cx).unwrap();
                assert_eq!(
                    parent_of(view.page_snapshot().unwrap(), "moving")
                        .unwrap()
                        .0
                        .id,
                    "target"
                );
                view.history(false, w, cx).unwrap();
                let snapshot = view.page_snapshot().unwrap();
                assert_ne!(parent_of(snapshot, "moving").unwrap().0.id, "target");
                assert!(matches!(
                    snapshot.block("target").unwrap().content,
                    BlockContent::List {
                        collapsed: true,
                        ..
                    }
                ));
                assert_eq!(view.document_selection().unwrap().focus, caret);
            },
        );
    }

    #[test]
    fn single_tab_failure_preserves_local_fold_and_document_history() {
        use blocksuite_playground_doc::session::PageDocSession;
        use y_octo::{SessionTxOrigin, TypePath, TypeTarget};

        for delete_key in [false, true] {
            with_seeded_view(
                |page, note| {
                    for id in ["target", "moving"] {
                        page.add_block(
                            id,
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Text".into(),
                            },
                            Some(note),
                            None,
                            2000,
                        )
                        .unwrap();
                    }
                },
                |view, w, cx| {
                    view.flow.local_collapsed.insert("target".into());
                    let page = view.page_mut().unwrap();
                    let mut peer =
                        PageDocSession::new(page.guid(), if page.client_id() == 1 { 2 } else { 1 })
                            .unwrap();
                    peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
                        .unwrap();
                    let session = peer.inner_mut();
                    session.begin_tx(SessionTxOrigin::Untracked).unwrap();
                    let target = TypeTarget::Path(TypePath::root("blocks").key("target"));
                    if delete_key {
                        session.map_remove(&target, "sys:children").unwrap();
                    } else {
                        session
                            .map_set(&target, "sys:children".into(), SessionValue::Any(Any::True))
                            .unwrap();
                    }
                    let update = session.commit_tx().unwrap().unwrap().update;
                    page.apply_remote_update_v1(&update).unwrap();
                    assert!(page.has_clean_single_parent_topology().unwrap());
                    let bytes = page.encode_update_v1().unwrap();
                    let commits = page.local_commits();
                    let history = (page.can_undo(), page.can_redo());
                    let collapsed = view.flow.local_collapsed.clone();
                    let env_rev = view.env_rev;
                    let ids = ["moving".to_owned()];

                    assert!(
                        view.indent_or_outdent_blocks(&ids, false, None, w, cx)
                            .is_err()
                    );
                    assert_eq!(view.flow.local_collapsed, collapsed);
                    assert_eq!(view.env_rev, env_rev);
                    let page = view.page().unwrap();
                    assert_eq!(page.encode_update_v1().unwrap(), bytes);
                    assert_eq!(page.local_commits(), commits);
                    assert_eq!((page.can_undo(), page.can_redo()), history);
                },
            );
        }
    }

    #[test]
    fn tab_noop_keeps_history_group_and_multiple_input_ids_use_batch() {
        use blocksuite_playground_doc::session::HistoryGroupId;

        with_seeded_view(
            |page, note| {
                for id in ["first", "second"] {
                    page.add_block(
                        id,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Text".into(),
                        },
                        Some(note),
                        None,
                        2000,
                    )
                    .unwrap();
                }
            },
            |view, w, cx| {
                let first = ["first".to_owned()];
                let group = HistoryGroupId::next();
                view.page_mut()
                    .unwrap()
                    .structural_edit_checked(
                        3000,
                        Some(group),
                        |page| {
                            page.insert_text("first", "prop:text", 4, "!", 3000)
                                .map(drop)
                        },
                        |_, _| Ok(()),
                    )
                    .unwrap();
                let before = view.page().unwrap().local_commits();
                for outdent in [false, true] {
                    assert!(
                        !view
                            .indent_or_outdent_blocks(&first, outdent, None, w, cx)
                            .unwrap()
                    );
                    assert_eq!(view.page().unwrap().local_commits(), before);
                    assert!(view.page().unwrap().is_history_group_open(group));
                }

                let _ = view.page_mut().unwrap().inner_mut();
                assert!(!view.page().unwrap().has_validation_shadow());
                let duplicate = ["second".to_owned(), "second".to_owned()];
                assert!(
                    view.indent_or_outdent_blocks(&duplicate, false, None, w, cx)
                        .unwrap()
                );
                assert!(view.page().unwrap().has_validation_shadow());
                assert_eq!(
                    parent_of(view.page_snapshot().unwrap(), "second")
                        .unwrap()
                        .0
                        .id,
                    "first"
                );
            },
        );
    }

    #[test]
    fn js_0275_page_title_vertical_keys_keep_native_horizontal_crossing() {
        with_seeded_view(
            |page, note| {
                page.add_block(
                    "first",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Body".into(),
                    },
                    Some(note),
                    None,
                    2000,
                )
                .unwrap();
            },
            |view, w, cx| {
                let root = view.page_snapshot().unwrap().root.as_ref().unwrap();
                let title_id = root.id.clone();
                let title_end = text_content(root).unwrap().encode_utf16().count() as u64;
                assert!(title_end > 2);
                for (id, offset, keys, dest, expected_offset) in [
                    ("first", 2, &["up"][..], "first", 0),
                    ("first", 4, &["up"], "first", 0),
                    ("first", 2, &["up", "up"], title_id.as_str(), title_end),
                    ("first", 0, &["up"], title_id.as_str(), title_end),
                    ("first", 0, &["left"], title_id.as_str(), title_end),
                    (&title_id, title_end, &["right"], "first", 0),
                    (&title_id, 0, &["down"], "first", 0),
                    (&title_id, 2, &["down"], "first", 0),
                    (&title_id, title_end, &["down"], "first", 0),
                ] {
                    view.change_selection(
                        DocumentSelection::caret(DocPoint::new(id, offset)),
                        w,
                        cx,
                    );
                    for key in keys {
                        view.editor_key_down(&key_event(key, Modifiers::default()), w, cx);
                    }
                    let selection = view.editor.selection.as_ref().unwrap();
                    assert!(selection.empty());
                    assert_eq!(
                        (selection.focus.block_id.as_str(), selection.focus.offset()),
                        (dest, expected_offset),
                        "{id}:{offset} {keys:?}",
                    );
                }

                view.change_selection(DocumentSelection::caret(DocPoint::new(&title_id, 2)), w, cx);
                view.replace_and_mark_text_in_range(None, "安", None, w, cx);
                for key in ["up", "down", "left", "right"] {
                    view.editor_key_down(&key_event(key, Modifiers::default()), w, cx);
                    assert!(view.editor.preedit.is_some(), "{key}");
                    let focus = &view.editor.selection.as_ref().unwrap().focus;
                    assert_eq!(
                        (focus.block_id.as_str(), focus.offset()),
                        (title_id.as_str(), 2)
                    );
                }
            },
        );
    }

    #[test]
    fn js_0275_page_title_down_traverses_each_wrapped_line() {
        with_seeded_view(
            |page, note| {
                let snapshot = page.read_page_snapshot().unwrap();
                let root = snapshot.root.as_ref().unwrap();
                let len = text_content(root).unwrap().encode_utf16().count();
                page.splice_editable_text(
                    &root.id,
                    &[(0..len, &"A long title wraps to another line. ".repeat(8))],
                    2000,
                )
                .unwrap();
                page.add_block("first", paragraph(), Some(note), None, 2001)
                    .unwrap();
            },
            |view, w, cx| {
                let layout = view.flow_layout().unwrap();
                let title = layout.blocks.first().unwrap();
                assert!(title.is_title_block);
                let start = DocPoint::new(&title.block_id, 0);
                let len = title.body.plain.encode_utf16().count() as u64;
                let end = DocPoint::new(&title.block_id, len);
                let mut rows: Vec<_> = (0..=len)
                    .map(|offset| {
                        let point = DocPoint::new(&title.block_id, offset);
                        title.caret_rect(point.caret).unwrap().y
                    })
                    .collect();
                rows.dedup();
                assert!(rows.len() >= 3);

                view.change_selection(DocumentSelection::caret(end.clone()), w, cx);
                view.editor_key_down(&key_event("up", Modifiers::default()), w, cx);
                let focus = &view.editor.selection.as_ref().unwrap().focus;
                assert_eq!(focus.block_id, title.block_id);
                assert!(
                    title.caret_rect(focus.caret).unwrap().y
                        < title.caret_rect(end.caret).unwrap().y
                );

                view.change_selection(DocumentSelection::caret(start), w, cx);
                for y in rows.into_iter().skip(1) {
                    view.editor_key_down(&key_event("down", Modifiers::default()), w, cx);
                    let focus = &view.editor.selection.as_ref().unwrap().focus;
                    assert_eq!(focus.block_id, title.block_id);
                    assert_eq!(title.caret_rect(focus.caret).unwrap().y, y);
                }
                view.editor_key_down(&key_event("down", Modifiers::default()), w, cx);
                assert_eq!(
                    view.editor.selection.as_ref().unwrap().focus,
                    DocPoint::new("first", 0),
                );

                // The Active Edgeless Note handles Down on its own path.
                view.set_mode_immediate(crate::PlaygroundMode::Edgeless, cx);
                assert!(
                    view.flow_layout()
                        .unwrap()
                        .block(&end.block_id)
                        .unwrap()
                        .is_title_block
                );
                view.editor.selection = Some(DocumentSelection::caret(end));
                assert!(
                    view.page_title_arrow(&key_event("down", Modifiers::default()), w, cx)
                        .is_none()
                );
            },
        );
    }

    #[test]
    fn js_0275_page_title_enter_splits_at_the_start_of_the_selection() {
        let title = "ABCD";
        for shift in [false, true] {
            for (anchor, focus) in [(1, 3), (3, 1), (0, 0), (2, 2), (4, 4)] {
                with_seeded_view(
                    |page, note| {
                        let snapshot = page.read_page_snapshot().unwrap();
                        let root = snapshot.root.as_ref().unwrap();
                        let len = text_content(root).unwrap().encode_utf16().count();
                        page.splice_editable_text(&root.id, &[(0..len, title)], 2000)
                            .unwrap();
                        page.add_block("first", BlockSpec::Divider, Some(note), None, 2001)
                            .unwrap();
                    },
                    |view, w, cx| {
                        let title_id = view
                            .page_snapshot()
                            .unwrap()
                            .root
                            .as_ref()
                            .unwrap()
                            .id
                            .clone();
                        let before = DocumentSelection {
                            anchor: DocPoint::new(&title_id, anchor),
                            focus: DocPoint::new(&title_id, focus),
                        };
                        view.change_selection(before.clone(), w, cx);
                        let modifiers = Modifiers {
                            shift,
                            ..Default::default()
                        };
                        view.editor_key_down(&key_event("enter", modifiers), w, cx);
                        let root = view.page_snapshot().unwrap().root.as_ref().unwrap();
                        let note = root
                            .children
                            .iter()
                            .find(|c| c.is_page_visible_note())
                            .unwrap();
                        let split = anchor.min(focus) as usize;
                        assert_eq!(text_content(root).unwrap(), &title[..split]);
                        assert_eq!(note.children.len(), 2);
                        let added = &note.children[0];
                        assert_eq!(added.flavour, "affine:paragraph");
                        assert_eq!(text_content(added).unwrap(), &title[split..]);
                        assert_eq!(note.children[1].id, "first");
                        assert_eq!(
                            view.editor.selection,
                            Some(DocumentSelection::caret(DocPoint::new(&added.id, 0)))
                        );

                        view.history(false, w, cx).unwrap();
                        assert_eq!(view.page_snapshot().unwrap().title(), title);
                        assert_eq!(view.editor.selection.as_ref(), Some(&before));
                    },
                );
            }
        }
    }

    #[test]
    fn js_0275_page_title_enter_keeps_title_sources_in_sync_without_a_visible_note() {
        use crate::directory::{
            EditorDocId, EditorDocMode, EditorDocSummary, InMemoryDocDirectory,
        };

        for (alt, shift) in [(true, false), (true, true), (false, false), (false, true)] {
            for edgeless_only in [false, true] {
                with_seeded_view(
                    |page, note| {
                        let snapshot = page.read_page_snapshot().unwrap();
                        let root = snapshot.root.as_ref().unwrap();
                        if edgeless_only {
                            page.set_block_prop(
                                note,
                                "prop:displayMode",
                                y_octo::SessionValue::Any(y_octo::Any::String("edgeless".into())),
                                2000,
                            )
                            .unwrap();
                        } else {
                            page.delete_block_subtree(&root.id, note, 2000).unwrap();
                        }
                    },
                    |view, w, cx| {
                        let root = view.page_snapshot().unwrap().root.as_ref().unwrap();
                        let title = text_content(root).unwrap().to_owned();
                        assert!(title.is_ascii() && title.len() > 1);
                        assert!(
                            !root
                                .children
                                .iter()
                                .any(|child| child.is_page_visible_note())
                        );
                        let original_children: Vec<_> =
                            root.children.iter().map(|child| child.id.clone()).collect();
                        let before = DocumentSelection::caret(DocPoint::new(&root.id, 1));
                        let page_id = EditorDocId::new(view.active_doc_id().unwrap());
                        view.set_doc_directory(Box::new(InMemoryDocDirectory::with_docs([
                            EditorDocSummary {
                                id: page_id.clone(),
                                title: title.clone(),
                                mode: EditorDocMode::Page,
                                updated_at_ms: 0,
                            },
                        ])));
                        let assert_title = |view: &PlaygroundView, expected: &str| {
                            assert_eq!(view.page_snapshot().unwrap().title(), expected);
                            assert_eq!(
                                view.doc_directory().doc_preview(&page_id).unwrap().title,
                                expected,
                                "directory title"
                            );
                            let pages = view.state.workspace.list_pages().unwrap();
                            let meta = pages
                                .iter()
                                .find(|page| page.id == page_id.as_str())
                                .unwrap();
                            assert_eq!(meta.title, expected, "workspace metadata title");
                            assert!(view.preflight_renamed_title.is_none());
                        };
                        assert_title(view, &title);
                        view.change_selection(before.clone(), w, cx);
                        let rev_before = view.doc_rev();
                        let modifiers = Modifiers {
                            alt,
                            shift,
                            ..Default::default()
                        };
                        view.editor_key_down(&key_event("enter", modifiers), w, cx);

                        if alt {
                            assert_title(view, &title);
                            assert_eq!(view.doc_rev(), rev_before);
                            let root = view.page_snapshot().unwrap().root.as_ref().unwrap();
                            assert!(
                                root.children
                                    .iter()
                                    .map(|child| &child.id)
                                    .eq(&original_children)
                            );
                            assert_eq!(view.editor.selection.as_ref(), Some(&before));
                            return;
                        }
                        assert_title(view, &title[..1]);
                        let root = view.page_snapshot().unwrap().root.as_ref().unwrap();
                        assert_eq!(root.children.len(), original_children.len() + 1);
                        let note = &root.children[0];
                        assert!(note.is_page_visible_note());
                        assert_eq!(note.children.len(), 1);
                        let paragraph = &note.children[0];
                        assert_eq!(paragraph.flavour, "affine:paragraph");
                        assert_eq!(text_content(paragraph).unwrap(), &title[1..]);
                        assert_eq!(
                            view.editor.selection,
                            Some(DocumentSelection::caret(DocPoint::new(&paragraph.id, 0)))
                        );

                        view.history(false, w, cx).unwrap();
                        assert_title(view, &title);
                        let root = view.page_snapshot().unwrap().root.as_ref().unwrap();
                        assert!(
                            root.children
                                .iter()
                                .map(|child| &child.id)
                                .eq(&original_children)
                        );
                        assert_eq!(view.editor.selection.as_ref(), Some(&before));
                    },
                );
            }
        }
    }

    #[test]
    fn js_0275_page_title_down_skips_media_or_inserts_undoable_paragraph() {
        for has_text in [true, false] {
            with_seeded_view(
                |page, note| {
                    page.add_block(
                        "image",
                        BlockSpec::Image {
                            source_id: "image-fixture".into(),
                            caption: String::new(),
                            width: 180.0,
                            height: 100.0,
                            xywh: None,
                        },
                        Some(note),
                        None,
                        2000,
                    )
                    .unwrap();
                    if has_text {
                        page.add_block("text", paragraph(), Some(note), None, 2001)
                            .unwrap();
                    }
                },
                |view, w, cx| {
                    let root = view.page_snapshot().unwrap().root.as_ref().unwrap();
                    let title_id = root.id.clone();
                    view.change_selection(
                        DocumentSelection::caret(DocPoint::new(&title_id, 1)),
                        w,
                        cx,
                    );
                    view.editor_key_down(&key_event("down", Modifiers::default()), w, cx);
                    let root = view.page_snapshot().unwrap().root.as_ref().unwrap();
                    let note = root
                        .children
                        .iter()
                        .find(|c| c.is_page_visible_note())
                        .unwrap();
                    assert_eq!(note.children.len(), 2);
                    let (text, image) = if has_text {
                        assert_eq!(note.children[1].id, "text");
                        (&note.children[1], &note.children[0])
                    } else {
                        (&note.children[0], &note.children[1])
                    };
                    assert_eq!(text.flavour, "affine:paragraph");
                    assert_eq!(text_content(text).unwrap(), "");
                    assert_eq!(image.id, "image");
                    let focus = &view.editor.selection.as_ref().unwrap().focus;
                    assert_eq!(focus, &DocPoint::new(&text.id, 0));
                    if !has_text {
                        view.history(false, w, cx).unwrap();
                        let root = view.page_snapshot().unwrap().root.as_ref().unwrap();
                        let note = root
                            .children
                            .iter()
                            .find(|c| c.is_page_visible_note())
                            .unwrap();
                        assert_eq!(note.children.len(), 1);
                        assert_eq!(note.children[0].id, "image");
                        let focus = &view.editor.selection.as_ref().unwrap().focus;
                        assert_eq!(focus, &DocPoint::new(&title_id, 1));
                    }
                },
            );
        }
    }

    #[test]
    fn mod_backspace_dedents_block_selection_and_block_start_caret() {
        with_seeded_view(
            |page, note| {
                for (id, parent) in [("outer", note), ("inner", "outer"), ("leaf", "inner")] {
                    page.add_block(
                        id,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "two words".into(),
                        },
                        Some(parent),
                        None,
                        2000,
                    )
                    .unwrap();
                }
            },
            |view, w, cx| {
                let command = cx.platform_info().os == ui::OperatingSystem::Mac;
                let modifier = Modifiers {
                    platform: command,
                    control: !command,
                    ..Default::default()
                };
                let press = key_event("backspace", modifier);
                let parent = |view: &PlaygroundView| {
                    parent_of(view.page_snapshot().unwrap(), "leaf")
                        .unwrap()
                        .0
                        .id
                        .clone()
                };
                let note = parent_of(view.page_snapshot().unwrap(), "outer")
                    .unwrap()
                    .0
                    .id
                    .clone();
                for whole_block in [true, false] {
                    if whole_block {
                        view.set_block_selection(vec!["leaf".into()], false, w, cx);
                    } else {
                        view.change_selection(
                            DocumentSelection::caret(DocPoint::new("leaf", 0)),
                            w,
                            cx,
                        );
                    }
                    view.editor_key_down(&press, w, cx);
                    assert_eq!(parent(view), note);
                    assert_eq!(view.block_text("leaf"), Some("two words"));
                    let rev = view.doc_rev;
                    view.editor_key_down(&press, w, cx);
                    assert_eq!(view.doc_rev, rev);
                    view.editor_key_down(&key_event("z", modifier), w, cx);
                    assert_eq!(parent(view), "inner");
                }

                view.change_selection(DocumentSelection::caret(DocPoint::new("leaf", 9)), w, cx);
                view.editor_key_down(&press, w, cx);
                assert_eq!(parent(view), "inner");
                assert_eq!(
                    view.block_text("leaf"),
                    Some(if command { "" } else { "two " })
                );
            },
        );
    }

    #[test]
    fn mod_keys_align_and_reorder_numbered_blocks_with_single_step_undo() {
        use blocksuite_playground_doc::read::TextAlign;

        with_seeded_view(
            |page, note| {
                for (id, order) in [("one", 1), ("two", 2)] {
                    page.add_block(
                        id,
                        list(ListType::Numbered, false, Some(order)),
                        Some(note),
                        None,
                        2000,
                    )
                    .unwrap();
                }
                page.add_block("child", paragraph(), Some("two"), None, 2001)
                    .unwrap();
            },
            |view, w, cx| {
                let command = cx.platform_info().os == ui::OperatingSystem::Mac;
                let modifier = Modifiers {
                    platform: command,
                    control: !command,
                    ..Default::default()
                };
                let shift = Modifiers {
                    shift: true,
                    ..modifier
                };
                let alt = Modifiers {
                    alt: true,
                    ..modifier
                };
                let snapshot = |view: &PlaygroundView| {
                    let page = view.page_snapshot().unwrap();
                    let (parent, _) = parent_of(page, "two").unwrap();
                    parent
                        .children
                        .iter()
                        .map(|node| {
                            let BlockContent::List {
                                order, text_align, ..
                            } = node.content
                            else {
                                panic!("expected a numbered item")
                            };
                            (node.id.clone(), order, text_align, node.children.len())
                        })
                        .collect::<Vec<_>>()
                };

                for whole_block in [false, true] {
                    if whole_block {
                        view.set_block_selection(vec!["two".into()], false, w, cx);
                    } else {
                        view.change_selection(
                            DocumentSelection::caret(DocPoint::new("two", 0)),
                            w,
                            cx,
                        );
                    }
                    for (key, align) in [
                        ("l", TextAlign::Left),
                        ("e", TextAlign::Center),
                        ("r", TextAlign::Right),
                    ] {
                        view.editor_key_down(&key_event(key, shift), w, cx);
                        assert_eq!(snapshot(view)[1].2, Some(align));
                        view.history(false, w, cx).unwrap();
                        assert_eq!(snapshot(view)[1].2, None);
                    }
                    let before = snapshot(view);
                    view.editor_key_down(&key_event("up", shift), w, cx);
                    assert_eq!(snapshot(view)[0], ("two".into(), Some(1), None, 1));
                    assert_eq!(snapshot(view)[1], ("one".into(), Some(2), None, 0));
                    if whole_block {
                        assert_eq!(view.editor.block_selection, ["two"]);
                    } else {
                        assert_eq!(
                            view.editor.selection.as_ref().unwrap().focus.block_id,
                            "two"
                        );
                    }
                    let revision = view.doc_rev;
                    view.editor_key_down(&key_event("up", alt), w, cx);
                    assert_eq!(view.doc_rev, revision);
                    view.editor_key_down(&key_event("down", alt), w, cx);
                    assert_eq!(snapshot(view), before);
                    view.history(false, w, cx).unwrap();
                    assert_eq!(snapshot(view)[0].0, "two");
                    view.history(false, w, cx).unwrap();
                    assert_eq!(snapshot(view), before);
                }
            },
        );
    }

    #[test]
    fn move_shortcuts_use_the_document_start_of_a_cross_block_text_selection() {
        with_seeded_view(
            |page, note| {
                for id in ["a", "b", "c", "d"] {
                    page.add_block(
                        id,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: format!("{id} paragraph"),
                        },
                        Some(note),
                        None,
                        2000,
                    )
                    .unwrap();
                }
            },
            |view, w, cx| {
                let command = cx.platform_info().os == ui::OperatingSystem::Mac;
                let modifier = Modifiers {
                    platform: command,
                    control: !command,
                    ..Default::default()
                };
                let block_order = |view: &PlaygroundView| {
                    parent_of(view.page_snapshot().unwrap(), "b")
                        .unwrap()
                        .0
                        .children
                        .iter()
                        .map(|child| child.id.clone())
                        .collect::<Vec<_>>()
                };
                let original = ["a", "b", "c", "d"];
                for backward in [false, true] {
                    let mut selection = DocumentSelection {
                        anchor: DocPoint::new("b", 2),
                        focus: DocPoint::new("c", 3),
                    };
                    if backward {
                        std::mem::swap(&mut selection.anchor, &mut selection.focus);
                    }
                    for modifiers in [
                        Modifiers {
                            alt: true,
                            ..modifier
                        },
                        Modifiers {
                            shift: true,
                            ..modifier
                        },
                    ] {
                        for (key, expected) in
                            [("up", ["b", "a", "c", "d"]), ("down", ["a", "c", "b", "d"])]
                        {
                            view.change_selection(selection.clone(), w, cx);
                            view.editor_key_down(&key_event(key, modifiers), w, cx);
                            assert_eq!(block_order(view), expected);
                            assert_eq!(view.editor.selection.as_ref(), Some(&selection));
                            view.editor_key_down(&key_event("z", modifier), w, cx);
                            assert_eq!(block_order(view), original);
                            assert_eq!(view.editor.selection.as_ref(), Some(&selection));
                        }
                    }
                }
            },
        );
    }

    #[test]
    fn unselected_typing_after_block_delete_escape_or_undo_never_hijacks_title() {
        with_seeded_view(
            |page, note_id| {
                page.add_block(
                    "p1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "One".into(),
                    },
                    Some(note_id),
                    None,
                    2001,
                )
                .unwrap();
                page.add_block(
                    "p2",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Two".into(),
                    },
                    Some(note_id),
                    None,
                    2002,
                )
                .unwrap();
            },
            |view, w, cx| {
                let root_id = view
                    .page_snapshot()
                    .unwrap()
                    .root
                    .as_ref()
                    .unwrap()
                    .id
                    .clone();
                let orig_title = view.block_text(&root_id).unwrap().to_owned();

                // 1. Esc -> Esc cancels block selection; typing must not alter title.
                view.change_selection(DocumentSelection::caret(DocPoint::new("p1", 0)), w, cx);
                view.editor_key_down(&key_event("escape", Modifiers::default()), w, cx);
                assert_eq!(view.block_selection(), &["p1".to_string()]);
                view.editor_key_down(&key_event("escape", Modifiers::default()), w, cx);
                assert!(view.block_selection().is_empty());
                assert!(view.document_selection().is_none());
                view.replace_text_in_range(None, "HijackEsc", w, cx);
                assert_eq!(view.block_text(&root_id).unwrap(), orig_title);

                // 2. Block delete -> typing must not alter title.
                view.change_selection(DocumentSelection::caret(DocPoint::new("p1", 0)), w, cx);
                view.editor_key_down(&key_event("escape", Modifiers::default()), w, cx);
                view.editor_key_down(&key_event("backspace", Modifiers::default()), w, cx);
                assert!(view.document_selection().is_none());
                view.replace_text_in_range(None, "HijackDel", w, cx);
                assert_eq!(view.block_text(&root_id).unwrap(), orig_title);

                // 3. Undo block delete -> typing must not alter title.
                let ctrl = Modifiers {
                    control: true,
                    ..Default::default()
                };
                view.editor_key_down(&key_event("z", ctrl), w, cx);
                view.replace_text_in_range(None, "HijackUndo", w, cx);
                assert_eq!(view.block_text(&root_id).unwrap(), orig_title);
            },
        );
    }

    #[test]
    fn collapsed_heading_enter_and_tab_into_collapsed_list_stay_visible_and_select_all_covers_hidden()
     {
        with_seeded_view(
            |page, note_id| {
                page.add_block(
                    "h1_a",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::H1,
                        text: "Section 1".into(),
                    },
                    Some(note_id),
                    None,
                    2001,
                )
                .unwrap();
                page.add_block(
                    "hidden_body",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Hidden body".into(),
                    },
                    Some(note_id),
                    None,
                    2002,
                )
                .unwrap();
                page.add_block(
                    "h1_b",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::H1,
                        text: "Section 2".into(),
                    },
                    Some(note_id),
                    None,
                    2003,
                )
                .unwrap();
                page.set_block_prop("h1_a", "prop:collapsed", SessionValue::Any(Any::True), 2004)
                    .unwrap();

                page.add_block(
                    "list_head",
                    BlockSpec::List {
                        list_type: ListType::Toggle,
                        text: "Toggle".into(),
                        checked: false,
                        order: None,
                    },
                    Some(note_id),
                    None,
                    2005,
                )
                .unwrap();
                page.add_block(
                    "list_child",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Child".into(),
                    },
                    Some("list_head"),
                    None,
                    2006,
                )
                .unwrap();
                page.set_block_prop(
                    "list_head",
                    "prop:collapsed",
                    SessionValue::Any(Any::True),
                    2007,
                )
                .unwrap();
                page.add_block(
                    "below_list",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Below".into(),
                    },
                    Some(note_id),
                    None,
                    2008,
                )
                .unwrap();
            },
            |view, w, cx| {
                // Collapsed heading Enter inserts after hidden_body and stays visible.
                view.change_selection(DocumentSelection::caret(DocPoint::new("h1_a", 9)), w, cx);
                view.editor_key_down(&key_event("enter", Modifiers::default()), w, cx);
                let new_id = view.document_selection().unwrap().focus.block_id.clone();
                view.replace_text_in_range(None, "Visible", w, cx);
                assert_eq!(view.block_text(&new_id).unwrap(), "Visible");
                let snap = view.page_snapshot().unwrap();
                let (note, _) = parent_of(snap, &new_id).unwrap();
                let pos_hidden = note
                    .children
                    .iter()
                    .position(|c| c.id == "hidden_body")
                    .unwrap();
                let pos_new = note.children.iter().position(|c| c.id == new_id).unwrap();
                let pos_h1_b = note.children.iter().position(|c| c.id == "h1_b").unwrap();
                assert!(pos_hidden < pos_new && pos_new < pos_h1_b);

                // Tab indenting below_list into collapsed list_head expands list_head.
                view.change_selection(
                    DocumentSelection::caret(DocPoint::new("below_list", 0)),
                    w,
                    cx,
                );
                view.editor_key_down(&key_event("tab", Modifiers::default()), w, cx);
                let snap = view.page_snapshot().unwrap();
                assert!(matches!(
                    snap.block("list_head").unwrap().content,
                    BlockContent::List {
                        collapsed: false,
                        ..
                    }
                ));
                assert_eq!(parent_of(snap, "below_list").unwrap().0.id, "list_head");

                // Select-all blocks covers hidden_body; deleting all leaves no zombie hidden text.
                view.select_all_blocks(w, cx);
                assert!(
                    view.block_selection().iter().any(|id| id == "hidden_body"),
                    "select_all_blocks must include collapsed hidden siblings"
                );
                view.editor_key_down(&key_event("backspace", Modifiers::default()), w, cx);
                let snap = view.page_snapshot().unwrap();
                assert!(snap.block("hidden_body").is_none());
            },
        );
    }

    #[test]
    fn multiblock_tab_block_selection_keys_mod_enter_renumber_page_nav_and_bracket_wrap() {
        with_seeded_view(
            |page, note_id| {
                page.add_block(
                    "n1",
                    BlockSpec::List {
                        list_type: ListType::Numbered,
                        text: "First".into(),
                        checked: false,
                        order: Some(1),
                    },
                    Some(note_id),
                    None,
                    2001,
                )
                .unwrap();
                page.add_block(
                    "n2",
                    BlockSpec::List {
                        list_type: ListType::Numbered,
                        text: "".into(),
                        checked: false,
                        order: Some(2),
                    },
                    Some(note_id),
                    None,
                    2002,
                )
                .unwrap();
                page.add_block(
                    "n3",
                    BlockSpec::List {
                        list_type: ListType::Numbered,
                        text: "Third".into(),
                        checked: false,
                        order: Some(3),
                    },
                    Some(note_id),
                    None,
                    2003,
                )
                .unwrap();
                page.add_block(
                    "code1",
                    BlockSpec::Code {
                        text: "let x = 1;".into(),
                        language: Some("rust".into()),
                        caption: String::new(),
                    },
                    Some(note_id),
                    None,
                    2004,
                )
                .unwrap();
                page.add_block(
                    "wrap_p",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "wrap target word".into(),
                    },
                    Some(note_id),
                    None,
                    2005,
                )
                .unwrap();
                page.add_block(
                    "p_parent",
                    BlockSpec::List {
                        list_type: ListType::Bulleted,
                        text: "Parent".into(),
                        checked: false,
                        order: None,
                    },
                    Some(note_id),
                    None,
                    2006,
                )
                .unwrap();
                page.add_block(
                    "p_a",
                    BlockSpec::List {
                        list_type: ListType::Bulleted,
                        text: "Item A".into(),
                        checked: false,
                        order: None,
                    },
                    Some(note_id),
                    None,
                    2007,
                )
                .unwrap();
                page.add_block(
                    "p_b",
                    BlockSpec::List {
                        list_type: ListType::Bulleted,
                        text: "Item B".into(),
                        checked: false,
                        order: None,
                    },
                    Some(note_id),
                    None,
                    2008,
                )
                .unwrap();
            },
            |view, w, cx| {
                let shift = Modifiers {
                    shift: true,
                    ..Default::default()
                };
                let cmd = Modifiers {
                    platform: cfg!(target_os = "macos"),
                    control: !cfg!(target_os = "macos"),
                    ..Default::default()
                };
                let cmd_alt = Modifiers {
                    platform: cfg!(target_os = "macos"),
                    control: !cfg!(target_os = "macos"),
                    alt: true,
                    ..Default::default()
                };

                // P1-5: Empty numbered list item Enter resets n3 order to 1.
                view.change_selection(DocumentSelection::caret(DocPoint::new("n2", 0)), w, cx);
                view.editor_key_down(&key_event("enter", Modifiers::default()), w, cx);
                assert!(matches!(
                    view.page_snapshot().unwrap().block("n3").unwrap().content,
                    BlockContent::List { order: Some(1), .. }
                ));

                // P1-6: Mod+Enter exits code block into a new paragraph below.
                view.change_selection(DocumentSelection::caret(DocPoint::new("code1", 5)), w, cx);
                view.editor_key_down(&key_event("enter", cmd), w, cx);
                assert_eq!(view.block_text("code1").unwrap(), "let x = 1;");
                let after_code = view.document_selection().unwrap().focus.block_id.clone();
                assert_ne!(after_code, "code1");

                // P2-1: Backtick marks code; bracket wraps and keeps inner selection.
                view.change_selection(
                    DocumentSelection {
                        anchor: DocPoint::new("wrap_p", 5),
                        focus: DocPoint::new("wrap_p", 11),
                    },
                    w,
                    cx,
                );
                view.replace_text_in_range(None, "`", w, cx);
                assert_eq!(view.block_text("wrap_p").unwrap(), "wrap target word");
                let (rich, _) = view.page().unwrap().read_editable_text("wrap_p").unwrap();
                assert!(rich.delta.iter().any(|op| matches!(
                    op,
                    TextDeltaOp::Insert { format: Some(f), .. } if f.get("code") == Some(&Any::True)
                )));
                view.replace_text_in_range(None, "(", w, cx);
                assert_eq!(view.block_text("wrap_p").unwrap(), "wrap (target) word");
                let sel = view.document_selection().unwrap();
                assert_eq!((sel.anchor.offset(), sel.focus.offset()), (6, 12));

                // P1-1: Cross-block text selection Tab indents both p_a & p_b under p_parent,
                // keeping selection; Shift+Tab restores them.
                view.change_selection(
                    DocumentSelection {
                        anchor: DocPoint::new("p_a", 2),
                        focus: DocPoint::new("p_b", 4),
                    },
                    w,
                    cx,
                );
                view.editor_key_down(&key_event("tab", Modifiers::default()), w, cx);
                let snap = view.page_snapshot().unwrap();
                assert_eq!(parent_of(snap, "p_a").unwrap().0.id, "p_parent");
                assert_eq!(parent_of(snap, "p_b").unwrap().0.id, "p_parent");
                assert_eq!(view.document_selection().unwrap().anchor.block_id, "p_a");
                assert_eq!(view.document_selection().unwrap().focus.block_id, "p_b");
                view.editor_key_down(&key_event("tab", shift), w, cx);
                let snap = view.page_snapshot().unwrap();
                assert_ne!(parent_of(snap, "p_a").unwrap().0.id, "p_parent");
                assert_ne!(parent_of(snap, "p_b").unwrap().0.id, "p_parent");

                // P1-1: Block selection Shift+Down, Tab, Mod+Alt+1, Enter on single text block.
                view.change_selection(DocumentSelection::caret(DocPoint::new("p_a", 0)), w, cx);
                view.editor_key_down(&key_event("escape", Modifiers::default()), w, cx);
                // Single text block Enter focuses end of p_a instead of adding empty block.
                view.editor_key_down(&key_event("enter", Modifiers::default()), w, cx);
                assert_eq!(view.document_selection().unwrap().focus.block_id, "p_a");
                assert_eq!(view.document_selection().unwrap().focus.offset(), 6);

                // Esc + Shift+Down selects p_a and p_b; Mod+Alt+1 converts both to H1.
                view.editor_key_down(&key_event("escape", Modifiers::default()), w, cx);
                view.editor_key_down(&key_event("down", shift), w, cx);
                assert_eq!(
                    view.block_selection(),
                    &["p_a".to_string(), "p_b".to_string()]
                );
                view.editor_key_down(&key_event("1", cmd_alt), w, cx);
                let snap = view.page_snapshot().unwrap();
                for id in view.block_selection() {
                    assert!(matches!(
                        snap.block(id).unwrap().content,
                        BlockContent::Paragraph {
                            kind: ParagraphType::H1,
                            ..
                        }
                    ));
                }

                // P1-4: PageUp from last block moves caret up toward top of document.
                view.editor_key_down(&key_event("enter", Modifiers::default()), w, cx);
                let bottom_id = view.document_selection().unwrap().focus.block_id.clone();
                view.editor_key_down(&key_event("pageup", Modifiers::default()), w, cx);
                assert_ne!(view.document_selection().unwrap().focus.block_id, bottom_id);
            },
        );
    }

    /// Blocks `(id, parent, kind, collapsed)` under `note`. Kinds: `h1`..`h3`, `p` (text), `l`
    /// (bulleted), `n` (numbered), `c` (callout), `d` (divider).
    type Layout = Vec<(String, String, &'static str, bool)>;

    fn build_page(layout: &Layout) -> blocksuite_playground_doc::session::PageDocSession {
        let mut page = blocksuite_playground_doc::session::PageDocSession::new("plan", 7).unwrap();
        let page_spec = BlockSpec::Page {
            title: String::new(),
        };
        page.add_block("page", page_spec, None, None, 1).unwrap();
        let note_spec = BlockSpec::Note { xywh: None };
        page.add_block("note", note_spec, Some("page"), None, 1)
            .unwrap();
        for (id, parent, kind, collapsed) in layout {
            let text = String::new();
            let heading = |paragraph_type| BlockSpec::Paragraph {
                paragraph_type,
                text: text.clone(),
            };
            let list = |list_type| BlockSpec::List {
                list_type,
                text: text.clone(),
                checked: false,
                order: None,
            };
            let spec = match *kind {
                "h1" => heading(ParagraphType::H1),
                "h2" => heading(ParagraphType::H2),
                "h3" => heading(ParagraphType::H3),
                "p" => heading(ParagraphType::Text),
                "l" => list(ListType::Bulleted),
                "n" => list(ListType::Numbered),
                "c" => BlockSpec::Callout {
                    icon: String::new(),
                    background_color: None,
                },
                _ => BlockSpec::Divider,
            };
            page.add_block(id, spec, Some(parent), None, 2).unwrap();
            if *collapsed {
                let value = SessionValue::Any(Any::True);
                page.set_block_prop(id, "prop:collapsed", value, 2).unwrap();
            }
        }
        page.stop_capturing().unwrap();
        page
    }

    /// A deterministic random layout of `count` blocks nested up to four levels, with a random
    /// selection of about a third of them.
    fn random_layout(seed: u64, count: usize) -> (Layout, Vec<String>) {
        let mut state = seed;
        let mut next = move |n: usize| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize % n
        };
        const KINDS: [&str; 10] = ["h1", "h2", "h3", "p", "p", "l", "l", "n", "c", "d"];
        let mut containers = vec![("note".to_string(), 0)];
        let (mut layout, mut ids) = (Layout::new(), Vec::new());
        for i in 0..count {
            let (parent, depth) = containers[next(containers.len())].clone();
            let (id, kind) = (format!("b{i}"), KINDS[next(KINDS.len())]);
            let collapsed = kind != "d" && kind != "c" && next(3) == 0;
            if depth < 4 && kind != "d" {
                containers.push((id.clone(), depth + 1));
            }
            if next(3) == 0 {
                ids.push(id.clone());
            }
            layout.push((id, parent, kind, collapsed));
        }
        (layout, ids)
    }

    /// The previous `dedent_selection_to_note` edit, which reads the live snapshot at each step.
    fn dedent_to_note_by_live_reads(
        page: &mut blocksuite_playground_doc::session::PageDocSession,
        ids: &[String],
    ) -> DocResult<bool> {
        let snapshot = page.read_page_snapshot()?;
        fn can_dedent_to_note<'a>(snapshot: &'a PageSnapshot, mut parent: &'a BlockNode) -> bool {
            if matches!(parent.content, BlockContent::Note { .. }) {
                return false;
            }
            while nests(parent) {
                let Some((ancestor, _)) = parent_of(snapshot, &parent.id) else {
                    return false;
                };
                if matches!(ancestor.content, BlockContent::Note { .. }) {
                    return true;
                }
                parent = ancestor;
            }
            false
        }
        let targets: Vec<String> = (snapshot.root.iter().flat_map(BlockNode::walk))
            .filter(|block| ids.contains(&block.id))
            .filter_map(|block| {
                let (parent, _) = parent_of(&snapshot, &block.id)?;
                can_dedent_to_note(&snapshot, parent).then(|| block.id.clone())
            })
            .collect();
        if targets.is_empty() {
            return Ok(false);
        }
        page.structural_edit(9, |page| {
            for id in targets.iter().rev() {
                loop {
                    let live = page.read_page_snapshot()?;
                    let Some((parent, slot)) = parent_of(&live, id) else {
                        break;
                    };
                    if matches!(parent.content, BlockContent::Note { .. }) {
                        break;
                    }
                    let Some((grandparent, parent_slot)) = parent_of(&live, &parent.id) else {
                        break;
                    };
                    let block = &parent.children[slot];
                    if block.heading_level().is_some()
                        && matches!(
                            block.content,
                            BlockContent::Paragraph {
                                collapsed: true,
                                ..
                            }
                        )
                    {
                        let end = slot_after_collapsed_heading(parent, slot);
                        for (offset, block) in parent.children[slot..end].iter().enumerate() {
                            let to = (parent_slot + 1 + offset) as u64;
                            page.reparent_block(&block.id, &parent.id, &grandparent.id, to, 9)?;
                        }
                    } else {
                        page.dedent_block(id, 9)?;
                    }
                }
            }
            Ok(())
        })?;
        Ok(true)
    }

    fn dedent_to_note_by_plan(
        page: &mut blocksuite_playground_doc::session::PageDocSession,
        ids: &[String],
    ) -> DocResult<bool> {
        let snapshot = page.read_page_snapshot()?;
        let steps = plan_dedent_to_note(&snapshot, ids);
        if steps.is_empty() {
            return Ok(false);
        }
        page.structural_edit(9, |page| {
            for &(id, reparent) in &steps {
                match reparent {
                    Some((from, to, slot)) => page.reparent_block(id, from, to, slot, 9)?,
                    None => page.dedent_block(id, 9)?,
                };
            }
            Ok(())
        })?;
        Ok(true)
    }

    #[test]
    fn dedent_to_note_plan_matches_live_reads_with_undo_redo_and_lifts_reexpanded_headings() {
        let layout = |rows: &[(&str, &str, &'static str, bool)]| -> Layout {
            rows.iter()
                .map(|&(id, parent, kind, c)| (id.into(), parent.into(), kind, c))
                .collect()
        };
        let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        // A collapsed heading under a list, selected with a block below it: lifting the child
        // first expands the heading, so the heading then adopts its tail siblings.
        let reexpanded = layout(&[
            ("l0", "note", "l", false),
            ("h", "l0", "h2", true),
            ("l1", "h", "l", false),
            ("c", "l1", "p", false),
            ("t1", "l0", "p", false),
            ("t2", "l0", "h3", false),
        ]);
        let mut cases = vec![
            (reexpanded.clone(), ids(&["h", "c"])),
            (
                layout(&[
                    ("l0", "note", "l", false),
                    ("l1", "l0", "n", false),
                    ("ha", "l1", "h1", true),
                    ("hb", "l1", "h2", false),
                    ("p", "l1", "p", false),
                    ("hc", "l1", "h1", false),
                    ("q", "l0", "h2", false),
                    ("r", "l0", "h1", false),
                ]),
                ids(&["ha"]),
            ),
            (
                layout(&[
                    ("l0", "note", "l", true),
                    ("l1", "l0", "l", true),
                    ("l2", "l1", "n", false),
                    ("l3", "l1", "n", false),
                    ("l4", "l0", "n", false),
                    ("d", "l1", "d", false),
                ]),
                ids(&["l1", "l2", "l3", "l4", "d"]),
            ),
        ];
        cases.extend((0..120).map(|seed| random_layout(seed, 24)));
        let mut lifted = 0;
        for (case, (layout, ids)) in cases.iter().enumerate() {
            let (mut live, mut planned) = (build_page(layout), build_page(layout));
            let by_live = dedent_to_note_by_live_reads(&mut live, ids);
            let by_plan = dedent_to_note_by_plan(&mut planned, ids);
            assert_eq!(by_live.as_ref().ok(), by_plan.as_ref().ok(), "case {case}");
            lifted += usize::from(matches!(by_plan, Ok(true)));
            let same = |live: &mut blocksuite_playground_doc::session::PageDocSession,
                        planned: &mut blocksuite_playground_doc::session::PageDocSession,
                        stage: &str| {
                let (a, b) = (
                    live.read_page_snapshot().unwrap(),
                    planned.read_page_snapshot().unwrap(),
                );
                assert_eq!(a, b, "case {case} {stage}");
            };
            same(&mut live, &mut planned, "edit");
            if matches!(by_plan, Ok(true)) {
                live.undo().unwrap();
                planned.undo().unwrap();
                same(&mut live, &mut planned, "undo");
                live.redo().unwrap();
                planned.redo().unwrap();
                same(&mut live, &mut planned, "redo");
            }
        }
        assert!(lifted > 60, "only {lifted} cases lifted blocks");

        let page = build_page(&reexpanded);
        let snapshot = page.read_page_snapshot().unwrap();
        let steps = plan_dedent_to_note(&snapshot, &ids(&["h", "c"]));
        assert!(steps.contains(&("h", None)), "{steps:?}");
    }

    #[test]
    fn index_lookups_match_tree_scans_for_top_level_ids_and_indent_targets() {
        for seed in 0..40 {
            let (layout, ids) = random_layout(seed, 18);
            let snapshot = build_page(&layout).read_page_snapshot().unwrap();
            let index = SnapshotParentIndex::new(&snapshot);
            assert!(!index.has_duplicate_ids);
            let root = snapshot.root.as_ref().unwrap();
            let set: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
            let mut seen = BTreeSet::new();
            let scanned: Vec<String> = (ids.iter())
                .filter(|id| id.as_str() != root.id && seen.insert(id.as_str()))
                .filter(|id| {
                    let mut cur = id.as_str();
                    while let Some((parent, _)) = parent_of(&snapshot, cur) {
                        if set.contains(parent.id.as_str()) {
                            return false;
                        }
                        cur = &parent.id;
                    }
                    true
                })
                .cloned()
                .collect();
            assert_eq!(
                top_level_block_ids(&snapshot, &index, &ids),
                scanned,
                "seed {seed}"
            );
            for dest in root.walk() {
                for parent in root.walk() {
                    for start in 0..parent.children.len() {
                        for end in start + 1..=parent.children.len().min(start + 3) {
                            let run = &parent.children[start..end];
                            let run_ids: Vec<String> = run.iter().map(|b| b.id.clone()).collect();
                            assert_eq!(
                                can_indent_run_into(dest, run),
                                crate::overlays::is_valid_reparent_target(root, &run_ids, &dest.id),
                                "seed {seed} dest {} run {run_ids:?}",
                                dest.id
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn bulk_convert_delete_and_prune_keep_only_live_nested_ids() {
        with_seeded_view(
            |page, note| {
                let list = || BlockSpec::List {
                    list_type: ListType::Bulleted,
                    text: "x".into(),
                    checked: false,
                    order: None,
                };
                for (id, parent) in [("l0", note), ("l1", "l0"), ("l2", note)] {
                    page.add_block(id, list(), Some(parent), None, 3).unwrap();
                }
                let text = BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "y".into(),
                };
                page.add_block("p", text, Some(note), None, 3).unwrap();
            },
            |view, w, cx| {
                view.flow.local_collapsed = ["l0", "ghost", "missing"].map(String::from).into();
                view.prune_local_collapsed();
                assert_eq!(view.flow.local_collapsed, ["l0".to_string()].into());

                view.editor.block_selection = ["l0", "l1", "p"].map(String::from).to_vec();
                let h1 = SlashCommand::Paragraph(ParagraphType::H1);
                assert!(view.convert_selected_blocks(h1, w, cx).unwrap());
                let selected = view.block_selection().to_vec();
                assert_eq!(selected.len(), 3);
                assert!(selected[0] != "l0" && selected[1] != "l1");
                let snap = view.page_snapshot().unwrap();
                for id in &selected {
                    assert_eq!(snap.block(id).unwrap().heading_level(), Some(1), "{id}");
                }

                view.flow.local_collapsed.extend([
                    selected[0].clone(),
                    selected[1].clone(),
                    "l2".to_owned(),
                ]);
                view.delete_blocks_by_ids(&selected[..2], w, cx).unwrap();
                assert_eq!(view.flow.local_collapsed, ["l2".to_owned()].into());
                let snap = view.page_snapshot().unwrap();
                assert!(selected[..2].iter().all(|id| snap.block(id).is_none()));
                assert!(snap.block("p").is_some() && snap.block("l2").is_some());
            },
        );
    }

    #[test]
    fn single_same_flavour_convert_uses_direct_path_without_shadow() {
        with_seeded_view(
            |page, note| {
                page.add_block(
                    "p1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "hello".into(),
                    },
                    Some(note),
                    None,
                    3,
                )
                .unwrap();
                page.add_block(
                    "l1",
                    BlockSpec::List {
                        list_type: ListType::Bulleted,
                        text: "item".into(),
                        checked: false,
                        order: None,
                    },
                    Some(note),
                    None,
                    3,
                )
                .unwrap();
            },
            |view, w, cx| {
                // Drop any shadow created while `with_seeded_view` cleared the showcase doc.
                let _ = view.page_mut().unwrap().inner_mut();
                assert!(!view.page_mut().unwrap().has_validation_shadow());
                let ids = vec!["p1".to_string()];
                assert!(
                    view.convert_blocks_by_ids(
                        &ids,
                        SlashCommand::Paragraph(ParagraphType::H2),
                        false,
                        w,
                        cx,
                    )
                    .unwrap()
                );
                assert!(!view.page_mut().unwrap().has_validation_shadow());
                assert_eq!(
                    view.page_snapshot()
                        .unwrap()
                        .block("p1")
                        .unwrap()
                        .heading_level(),
                    Some(2)
                );

                // Same-value H2 -> H2 writes nothing.
                let commits_before = view.local_commits();
                assert!(
                    view.convert_blocks_by_ids(
                        &ids,
                        SlashCommand::Paragraph(ParagraphType::H2),
                        false,
                        w,
                        cx,
                    )
                    .unwrap()
                );
                assert_eq!(view.local_commits(), commits_before);
                assert!(!view.page_mut().unwrap().has_validation_shadow());

                // Todo conversion falls back cleanly.
                let list_ids = vec!["l1".to_string()];
                assert!(
                    view.convert_blocks_by_ids(
                        &list_ids,
                        SlashCommand::List(ListType::Todo),
                        false,
                        w,
                        cx,
                    )
                    .unwrap()
                );
                assert!(view.page_mut().unwrap().has_validation_shadow());
            },
        );
    }

    #[test]
    fn overlay_format_turn_into_drops_target_for_in_place_reuse_and_undo_redo() {
        with_seeded_view(
            |page, note| {
                page.add_block(
                    "p1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "hello world".into(),
                    },
                    Some(note),
                    None,
                    3,
                )
                .unwrap();
            },
            |view, w, cx| {
                // Drop any shadow created while `with_seeded_view` cleared the showcase doc,
                // then re-warm the snapshot cache before capturing `ptr_before`.
                let _ = view.page_mut().unwrap().inner_mut();
                view.refresh_document();
                assert!(!view.page().unwrap().has_validation_shadow());
                assert!(view.active_overlay_target().is_some());

                let sel = DocumentSelection {
                    anchor: DocPoint::new("p1", 1),
                    focus: DocPoint::new("p1", 5),
                };
                view.change_selection(sel.clone(), w, cx);
                let ptr_before = std::sync::Arc::as_ptr(&view.shared_page_snapshot().unwrap());

                view.dispatch_overlay(
                    crate::overlays::OverlayEvent::FormatTurnInto(SlashCommand::Paragraph(
                        ParagraphType::H2,
                    )),
                    w,
                    cx,
                );

                assert!(!view.page().unwrap().has_validation_shadow());
                let snap_after = view.shared_page_snapshot().unwrap();
                assert_eq!(ptr_before, std::sync::Arc::as_ptr(&snap_after));
                assert_eq!(snap_after.block("p1").unwrap().heading_level(), Some(2));
                // `run_slash_command` collapses the selection to a caret at `focus.offset()`.
                let caret_after = DocumentSelection::caret(DocPoint::new("p1", 5));
                assert_eq!(view.editor.selection, Some(caret_after));
                drop(snap_after);

                view.history(false, w, cx).unwrap();
                assert_eq!(
                    view.page_snapshot()
                        .unwrap()
                        .block("p1")
                        .unwrap()
                        .heading_level(),
                    None
                );
                assert_eq!(view.editor.selection, Some(sel));

                view.history(true, w, cx).unwrap();
                assert_eq!(
                    view.page_snapshot()
                        .unwrap()
                        .block("p1")
                        .unwrap()
                        .heading_level(),
                    Some(2)
                );
                assert!(view.editor.selection.is_some());
            },
        );
    }

    #[test]
    fn overlay_format_turn_into_preserves_externally_held_snapshot() {
        with_seeded_view(
            |page, note| {
                page.add_block(
                    "p1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "hello world".into(),
                    },
                    Some(note),
                    None,
                    3,
                )
                .unwrap();
            },
            |view, w, cx| {
                let _ = view.page_mut().unwrap().inner_mut();
                assert!(view.active_overlay_target().is_some());
                view.change_selection(
                    DocumentSelection {
                        anchor: DocPoint::new("p1", 0),
                        focus: DocPoint::new("p1", 5),
                    },
                    w,
                    cx,
                );
                let held = view.shared_page_snapshot().unwrap();
                fn para_text(snap: &PageSnapshot) -> (ParagraphType, &str) {
                    match &snap.block("p1").unwrap().content {
                        BlockContent::Paragraph { kind, text, .. } => (*kind, text.plain.as_str()),
                        other => panic!("expected paragraph, got {other:?}"),
                    }
                }
                assert_eq!(para_text(&held), (ParagraphType::Text, "hello world"));

                view.dispatch_overlay(
                    crate::overlays::OverlayEvent::FormatTurnInto(SlashCommand::Paragraph(
                        ParagraphType::H2,
                    )),
                    w,
                    cx,
                );

                assert_eq!(para_text(&held), (ParagraphType::Text, "hello world"));
                let snap_after = view.shared_page_snapshot().unwrap();
                assert_eq!(para_text(&snap_after), (ParagraphType::H2, "hello world"));
                assert_ne!(
                    std::sync::Arc::as_ptr(&held),
                    std::sync::Arc::as_ptr(&snap_after)
                );
            },
        );
    }

    #[test]
    fn overlay_format_turn_into_single_block_selection_reuses_snapshot_without_shadow() {
        with_seeded_view(
            |page, note| {
                page.add_block(
                    "p1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "hello world".into(),
                    },
                    Some(note),
                    None,
                    3,
                )
                .unwrap();
            },
            |view, w, cx| {
                let _ = view.page_mut().unwrap().inner_mut();
                view.refresh_document();
                assert!(!view.page().unwrap().has_validation_shadow());
                assert!(view.active_overlay_target().is_some());
                view.editor.selection = None;
                view.editor.block_selection = vec!["p1".to_string()];
                view.editor.block_selection_anchor = Some("p1".to_string());
                view.editor.block_selection_focus = Some("p1".to_string());
                let ptr_before = std::sync::Arc::as_ptr(&view.shared_page_snapshot().unwrap());

                view.dispatch_overlay(
                    crate::overlays::OverlayEvent::FormatTurnInto(SlashCommand::Paragraph(
                        ParagraphType::H2,
                    )),
                    w,
                    cx,
                );

                assert!(!view.page().unwrap().has_validation_shadow());
                let snap_after = view.shared_page_snapshot().unwrap();
                assert_eq!(ptr_before, std::sync::Arc::as_ptr(&snap_after));
                assert_eq!(snap_after.block("p1").unwrap().heading_level(), Some(2));
            },
        );
    }
}
