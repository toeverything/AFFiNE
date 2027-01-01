use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    fmt,
    rc::Rc,
    sync::Arc,
};

use blocksuite_editor::directory::{EditorDocId, WorkspaceDocDirectory};
use blocksuite_playground_doc::{
    DocError, DocResult,
    read::{BlockContent, BlockNode, PageSnapshot},
    schema::BlockSpec,
    session::{HistoryGroupId, PageDocSession, SelectionSnapshot},
};
use ui::{Context, Modifiers, Window};
use y_octo::{PathSegment, SessionCommit};

use super::{DocPoint, DocumentSelection, input_handler::paragraph};
use crate::{PlaygroundMode, PlaygroundView};

/// Outcome of a committed [`PlaygroundView::edit_page`] compound edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageEdit<R> {
    pub value: R,
    pub changed_blocks: Vec<String>,
}

/// Reason [`PlaygroundView::edit_page`] rejected a compound page edit.
#[derive(Debug)]
pub enum EditRejected {
    ReadOnly,
    ActiveComposition,
    MissingPage,
    Doc(DocError),
}

impl fmt::Display for EditRejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnly => f.write_str("page is read-only"),
            Self::ActiveComposition => f.write_str("input method composition is active"),
            Self::MissingPage => f.write_str("no active page"),
            Self::Doc(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for EditRejected {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Doc(err) => Some(err),
            Self::ReadOnly | Self::ActiveComposition | Self::MissingPage => None,
        }
    }
}

impl From<DocError> for EditRejected {
    fn from(err: DocError) -> Self {
        Self::Doc(err)
    }
}

fn read_root_title(page: &PageDocSession, root_id: Option<&str>) -> DocResult<String> {
    match root_id {
        Some(id) => Ok(page.read_editable_text(id)?.0.plain),
        None => Ok(page.read_page_snapshot()?.title().to_string()),
    }
}

fn changed_block_ids(commit: &SessionCommit<SelectionSnapshot>) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for change in &commit.changed {
        let Some(path) = &change.path else {
            continue;
        };
        if path.root != "blocks" {
            continue;
        }
        match path.segments.first() {
            None => ids.extend(change.keys.iter().cloned()),
            Some(PathSegment::Key(id)) => {
                ids.insert(id.clone());
            }
            Some(_) => {}
        }
    }
    ids.into_iter().collect()
}

impl PlaygroundView {
    pub(crate) fn has_active_ime_composition(&self, cx: &ui::App) -> bool {
        self.editor.composing()
            || self.has_inline_preedit()
            || self
                .caption_editor
                .as_ref()
                .is_some_and(|ed| ed.input.composing())
            || self
                .overlays
                .active_text_field()
                .is_some_and(crate::overlays::LinkBar::composing)
            || self
                .overlays
                .card_alias_prompt()
                .is_some_and(|(p, e)| p.active_input().composing() || e.description.composing())
            || self
                .edgeless
                .authoring
                .label_editor()
                .is_some_and(|ed| ed.composing())
            || self
                .edgeless_link_picker_query()
                .is_some_and(|q| q.composing())
            || self.has_edgeless_label_link_composition(cx)
            || self.page_find.as_ref().is_some_and(|f| {
                f.input.read(cx).composing()
                    || f.replacement
                        .as_ref()
                        .is_some_and(|r| r.read(cx).composing())
            })
    }

    /// Run a compound structural page edit in one tracked transaction with the read-only and
    /// active-composition guards, single-step undo isolation, and full view refresh.
    ///
    /// Every check that can fail runs before the live transaction opens, so an `Err` means the
    /// document is unchanged. After the commit, only steps that cannot fail run.
    pub fn edit_page<R>(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut PageDocSession) -> DocResult<R> + Clone,
    ) -> Result<PageEdit<R>, EditRejected> {
        self.edit_page_with_group(None, cx, edit)
    }

    /// Run a page edit in the same undo step as consecutive edits with this group ID.
    pub fn edit_page_in_group<R>(
        &mut self,
        group: HistoryGroupId,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut PageDocSession) -> DocResult<R> + Clone,
    ) -> Result<PageEdit<R>, EditRejected> {
        self.edit_page_with_group(Some(group), cx, edit)
    }

    /// Run a page edit with an optional undo group.
    pub fn edit_page_with_group<R>(
        &mut self,
        group: Option<HistoryGroupId>,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut PageDocSession) -> DocResult<R> + Clone,
    ) -> Result<PageEdit<R>, EditRejected> {
        if self.active_mode_readonly() {
            return Err(EditRejected::ReadOnly);
        }
        if self.has_active_ime_composition(cx) {
            return Err(EditRejected::ActiveComposition);
        }
        let page_id = self.page_id.clone().ok_or(EditRejected::MissingPage)?;
        let before_sel = self.selection_snapshot();
        let prev_reveal = self.editor.reveal;
        let now_ms = self.now_ms(cx) as u64;
        let root_id = self
            .snapshot
            .as_ref()
            .and_then(|s| s.root.as_ref())
            .map(|root| root.id.clone());
        let cached_title = self.page_titles.get(&page_id).cloned();
        let database_readonly = self.database_readonly;
        let page = self
            .state
            .workspace
            .page_mut(&page_id)
            .ok_or(EditRejected::MissingPage)?;
        let continuing_group = group.is_some_and(|id| page.is_history_group_open(id));
        let previous_title = read_root_title(page, root_id.as_deref())?;
        let restore_title = cached_title.unwrap_or_else(|| previous_title.clone());
        let pre_snapshot: Option<Arc<PageSnapshot>> = match self.snapshot.clone() {
            Some(snapshot) => Some(snapshot),
            None => Some(Arc::new(page.read_page_snapshot()?)),
        };
        // A view without a snapshot yet reads the page, so the gate never fails open.
        let database_blocks = match pre_snapshot.as_deref() {
            _ if !database_readonly => BTreeSet::new(),
            Some(snapshot) => database_block_ids(snapshot),
            None => BTreeSet::new(),
        };
        let dir: &mut dyn WorkspaceDocDirectory = match self.custom_doc_directory.as_deref_mut() {
            Some(custom) => custom,
            None => &mut self.default_doc_directory,
        };
        let mut preflight_title = None;
        let database_rejected = Cell::new(false);
        let locked_rejected = Cell::new(false);
        let output = Rc::new(RefCell::new(None));
        let slot = Rc::clone(&output);
        let result = page.structural_edit_checked(
            now_ms,
            group,
            move |page| {
                *slot.borrow_mut() = Some(edit(page)?);
                Ok(())
            },
            |validated, commit| {
                if let Some(pre_snap) = pre_snapshot.as_deref() {
                    let pre_lock = super::lock_guard::SnapshotLockIndex::new(pre_snap);
                    let changed = changed_block_ids(commit);
                    let locked_touched: Vec<&str> = changed
                        .iter()
                        .map(String::as_str)
                        .filter(|id| pre_lock.is_block_locked(id))
                        .collect();
                    if !locked_touched.is_empty() {
                        let post_snap = validated.read_page_snapshot()?;
                        let post_lock = super::lock_guard::SnapshotLockIndex::new(&post_snap);
                        if locked_touched.iter().any(|id| {
                            post_snap.block(id).is_none() || post_lock.is_block_locked(id)
                        }) {
                            locked_rejected.set(true);
                            return Err(DocError::InvalidState(
                                "block is in a locked subtree".into(),
                            ));
                        }
                    }
                }
                if database_readonly {
                    // Blocks that were or became database blocks, rows included, so a new or
                    // converted database is refused as well.
                    let created = database_block_ids(&validated.read_page_snapshot()?);
                    if changed_block_ids(commit)
                        .iter()
                        .any(|id| database_blocks.contains(id) || created.contains(id))
                    {
                        database_rejected.set(true);
                        return Err(DocError::InvalidState("database is read-only".into()));
                    }
                }
                let next_title = read_root_title(validated, root_id.as_deref())?;
                if next_title != previous_title {
                    let summary = dir
                        .rename_doc_title(&EditorDocId::new(&page_id), &next_title)
                        .map_err(|err| {
                            DocError::InvalidState(format!("title update rejected: {err}"))
                        })?;
                    preflight_title = Some(summary.title);
                }
                Ok(())
            },
        );
        // Release the pre-edit `Arc<PageSnapshot>` immediately so `apply_page_commit` /
        // `layout_cache` can mutate `self.snapshot` in place (`Arc::strong_count == 1`).
        drop(pre_snapshot);
        // The directory took the new title before the live pass. Without a commit, give it back.
        let commit = match result {
            Ok(Some(commit)) => commit,
            failed => {
                if preflight_title.is_some() {
                    let _ = self
                        .doc_directory_mut()
                        .rename_doc_title(&EditorDocId::new(&page_id), &restore_title);
                }
                self.preflight_renamed_title = None;
                return match failed {
                    Ok(_) => match output.borrow_mut().take() {
                        Some(value) => Ok(PageEdit {
                            value,
                            changed_blocks: Vec::new(),
                        }),
                        None => Err(EditRejected::Doc(DocError::InvalidState(
                            "edit produced no output".into(),
                        ))),
                    },
                    Err(_) if database_rejected.get() || locked_rejected.get() => {
                        Err(EditRejected::ReadOnly)
                    }
                    Err(err) => Err(EditRejected::Doc(err)),
                };
            }
        };
        let Some(value) = output.borrow_mut().take() else {
            self.did_edit_in(Some(commit), None, None, cx);
            return Err(EditRejected::Doc(DocError::InvalidState(
                "committed edit produced no output".into(),
            )));
        };
        if let Some(accepted) = preflight_title {
            self.preflight_renamed_title = Some((page_id, accepted));
        }
        let changed_blocks = changed_block_ids(&commit);
        if let Some(before) = before_sel
            && let Some(page) = self.page()
        {
            let selection = page.resolve_selection_snapshot(&before).ok().flatten();
            // The commit is in the document: a missing undo selection only loses the caret
            // that undo restores, so it must not turn the committed edit into an error.
            if !continuing_group {
                let _ = page.set_undo_selection_snapshot(before);
            }
            self.editor.selection = selection.map(|selection| DocumentSelection {
                anchor: DocPoint::new(selection.anchor.0, selection.anchor.1),
                focus: DocPoint::new(selection.focus.0, selection.focus.1),
            });
        }
        self.editor.last_typing = None;
        self.capture_reading_anchor();
        self.did_edit_in(Some(commit), None, None, cx);
        self.editor.reveal = prev_reveal;
        self.prune_dangling_selection(None, cx);
        self.sync_equation_target();
        Ok(PageEdit {
            value,
            changed_blocks,
        })
    }

    pub(super) fn handle_enter_key(
        &mut self,
        modifiers: Modifiers,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if modifiers.secondary(cx) && !modifiers.alt {
            return self.handle_mod_enter(w, cx);
        }
        let root = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.root.as_ref());
        let title_selection = self.editor.selection.as_ref().filter(|selection| {
            self.mode == PlaygroundMode::Page
                && root.is_some_and(|title| {
                    title.id == selection.anchor.block_id || title.id == selection.focus.block_id
                })
        });
        let modified = modifiers.number_of_modifiers() != u8::from(modifiers.shift);
        if modified
            && title_selection
                .is_some_and(|selection| selection.anchor.block_id == selection.focus.block_id)
        {
            return Ok(());
        }
        // A range ending in the title follows the block split on plain Shift+Enter.
        let soft_break = modifiers.shift && (modified || title_selection.is_none());
        self.edit_key("enter", soft_break, w, cx)
    }

    pub(super) fn split_page_title(
        &mut self,
        selection: &DocumentSelection,
        root: &BlockNode,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if self.mode != PlaygroundMode::Page
            || selection.anchor.block_id != selection.focus.block_id
            || !matches!(root.content, BlockContent::Page { .. })
        {
            return Ok(false);
        }
        let offset = selection.anchor.offset().min(selection.focus.offset());
        let note_id = (!root.children.iter().any(|node| node.is_page_visible_note()))
            .then(|| self.fresh_block_id());
        let paragraph_id = self.fresh_block_id();
        let now = self.now_ms(cx) as u64;
        self.edit_page(cx, |page| {
            if let Some(note_id) = &note_id {
                page.add_block(
                    note_id,
                    BlockSpec::Note { xywh: None },
                    Some(&root.id),
                    Some(0),
                    now,
                )?;
            }
            page.split_text_block(&root.id, &paragraph_id, offset, paragraph(), now)?;
            Ok(())
        })
        .map_err(|err| match err {
            EditRejected::Doc(err) => err,
            other => DocError::InvalidState(other.to_string()),
        })?;
        self.change_selection(
            DocumentSelection::caret(DocPoint::new(paragraph_id, 0)),
            w,
            cx,
        );
        Ok(true)
    }
}

/// IDs of every `affine:database` block and the blocks under it (rows and their children).
fn database_block_ids(snapshot: &PageSnapshot) -> BTreeSet<String> {
    fn collect(node: &BlockNode, inside: bool, ids: &mut BTreeSet<String>) {
        let inside = inside || node.flavour == "affine:database";
        if inside {
            ids.insert(node.id.clone());
        }
        for child in &node.children {
            collect(child, inside, ids);
        }
    }
    let mut ids = BTreeSet::new();
    for node in snapshot.root.iter().chain(&snapshot.detached) {
        collect(node, false, &mut ids);
    }
    ids
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, time::Duration};

    use blocksuite_editor::directory::{
        DirectoryError, DocQueryPage, DocQueryRequest, EditorDocId, EditorDocMode,
        EditorDocSummary, WorkspaceDocDirectory,
    };
    use blocksuite_playground_doc::{
        DocError,
        schema::{BlockSpec, ParagraphType},
    };
    use ui::EntityInputHandler as _;

    use super::*;
    use crate::{
        PlaygroundOptions,
        editor_session::text_content,
        overlays::{ActiveSelection, FormatAction, OverlayEvent},
        tests::{open, set_caret, type_text},
    };

    fn page_paragraph_ids(view: &PlaygroundView) -> Vec<(String, String)> {
        let snap = view.page_snapshot().unwrap();
        let note = snap
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .find(|n| n.flavour == "affine:note")
            .unwrap();
        note.children
            .iter()
            .map(|n| (n.id.clone(), text_content(n).unwrap_or("").to_string()))
            .collect()
    }

    #[test]
    fn edit_page_guards_readonly_and_active_ime_with_zero_writes() {
        #[derive(Clone, Copy)]
        enum GuardCase {
            ReadOnly,
            EdgelessReadOnly,
            BodyComposition,
            LinkBarComposition,
            EdgelessLabelLinkComposition,
            MissingPage,
        }

        let cases = [
            ("read_only", GuardCase::ReadOnly),
            ("edgeless_read_only", GuardCase::EdgelessReadOnly),
            ("body_composition", GuardCase::BodyComposition),
            ("link_bar_composition", GuardCase::LinkBarComposition),
            (
                "edgeless_label_link_composition",
                GuardCase::EdgelessLabelLinkComposition,
            ),
            ("missing_page", GuardCase::MissingPage),
        ];

        for (name, case) in cases {
            let session = open(1280, 800, PlaygroundOptions::default());
            let _ = session.frame();
            let first_id = session.view(|v, _| page_paragraph_ids(v)[0].0.clone());

            match case {
                GuardCase::ReadOnly => {
                    session.view(|v, cx| v.set_page_readonly(true, cx));
                }
                GuardCase::EdgelessReadOnly => {
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                v.set_mode(PlaygroundMode::Edgeless, w, cx);
                                v.set_edgeless_readonly(true, w, cx);
                            })
                            .unwrap();
                    });
                }
                GuardCase::BodyComposition => {
                    set_caret(&session, &first_id, 0);
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                v.replace_and_mark_text_in_range(None, "ni", None, w, cx);
                            })
                            .unwrap();
                    });
                }
                GuardCase::LinkBarComposition => {
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                v.dispatch_overlay(
                                    OverlayEvent::SetSelection(Some(ActiveSelection {
                                        block_id: first_id.clone(),
                                        start_utf16: 0,
                                        end_utf16: 2,
                                    })),
                                    w,
                                    cx,
                                );
                                v.dispatch_overlay(OverlayEvent::Format(FormatAction::Link), w, cx);
                                v.replace_and_mark_text_in_range(None, "ni", None, w, cx);
                            })
                            .unwrap();
                    });
                }
                GuardCase::EdgelessLabelLinkComposition => {
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                v.set_mode(PlaygroundMode::Edgeless, w, cx);
                            })
                            .unwrap();
                    });
                    let _ = session.frame();
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                assert!(v.edgeless_begin_inline_edit("collect", w, cx));
                                v.edgeless_label_input(w, cx, |ed| ed.select(0..2));
                                assert!(v.edgeless_format_label(FormatAction::Link, w, cx));
                                v.mark_edgeless_label_link_preedit("ni", w, cx);
                            })
                            .unwrap();
                    });
                }
                GuardCase::MissingPage => {
                    session.view(|v, _| v.page_id = None);
                }
            }

            let (rev_before, sv_before, can_undo_before) = session.view(|v, _| {
                (
                    v.doc_rev(),
                    v.page()
                        .map(|p| p.encode_state_vector_v1().unwrap())
                        .unwrap_or_default(),
                    v.page().is_some_and(|p| p.can_undo()),
                )
            });

            let result = session.view(|v, cx| {
                v.edit_page(cx, |page| {
                    page.insert_text(&first_id, "prop:text", 0, "X", 10)
                })
            });

            match case {
                GuardCase::ReadOnly | GuardCase::EdgelessReadOnly => {
                    assert!(matches!(result, Err(EditRejected::ReadOnly)), "{name}")
                }
                GuardCase::BodyComposition
                | GuardCase::LinkBarComposition
                | GuardCase::EdgelessLabelLinkComposition => {
                    assert!(
                        matches!(result, Err(EditRejected::ActiveComposition)),
                        "{name}"
                    )
                }
                GuardCase::MissingPage => {
                    assert!(matches!(result, Err(EditRejected::MissingPage)), "{name}")
                }
            }

            let (rev_after, sv_after, can_undo_after) = session.view(|v, _| {
                (
                    v.doc_rev(),
                    v.page()
                        .map(|p| p.encode_state_vector_v1().unwrap())
                        .unwrap_or_default(),
                    v.page().is_some_and(|p| p.can_undo()),
                )
            });
            assert_eq!(rev_after, rev_before, "{name}: doc_rev unchanged");
            assert_eq!(sv_after, sv_before, "{name}: CRDT unchanged");
            assert_eq!(
                can_undo_after, can_undo_before,
                "{name}: undo stack unchanged"
            );
        }
    }

    #[test]
    fn edit_page_gates_edgeless_and_database_readonly_before_any_write() {
        // (name, database_readonly, edgeless mode with its read-only gate, target, rejected)
        let cases = [
            ("edgeless_writable", false, Some(false), None, false),
            ("database_row", true, None, Some("showcase-db-row-1"), true),
            (
                "database_block",
                true,
                None,
                Some("showcase-database"),
                true,
            ),
            ("new_database", true, None, Some("new-database"), true),
            ("database_readonly_paragraph", true, None, None, false),
        ];
        for (name, database_readonly, edgeless, target, rejected) in cases {
            let session = open(
                1280,
                800,
                PlaygroundOptions {
                    database_readonly,
                    ..PlaygroundOptions::default()
                },
            );
            let _ = session.frame();
            if let Some(readonly) = edgeless {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |v, w, cx| {
                            v.set_mode(PlaygroundMode::Edgeless, w, cx);
                            v.set_edgeless_readonly(readonly, w, cx);
                        })
                        .unwrap();
                });
                let _ = session.frame();
            }
            let (target, root_id, title, sv0, rev0) = session.view(|v, _| {
                let snap = v.page_snapshot().unwrap();
                (
                    target.map_or_else(|| page_paragraph_ids(v)[0].0.clone(), str::to_owned),
                    snap.root.as_ref().unwrap().id.clone(),
                    snap.title().to_string(),
                    v.page().unwrap().encode_state_vector_v1().unwrap(),
                    v.doc_rev(),
                )
            });
            // Each edit also renames the page, so a rejection must also skip the rename.
            let title_len = title.encode_utf16().count() as u64;
            let result = session.view(|v, cx| {
                v.edit_page(cx, move |page| {
                    if target == "new-database" {
                        let spec = BlockSpec::Database(PlaygroundView::showcase_database_spec());
                        page.add_block(&target, spec, Some("showcase-note"), None, 10)?;
                    } else if target == "showcase-database" {
                        let flag = y_octo::SessionValue::Any(y_octo::Any::True);
                        page.set_block_prop(&target, "prop:probe", flag, 10)?;
                    } else {
                        page.insert_text(&target, "prop:text", 0, "X", 10)?;
                    }
                    page.insert_text(&root_id, "prop:title", title_len, "!", 10)?;
                    Ok(())
                })
            });
            session.view(|v, _| {
                let sv = v.page().unwrap().encode_state_vector_v1().unwrap();
                if rejected {
                    assert!(matches!(result, Err(EditRejected::ReadOnly)), "{name}");
                    assert_eq!(sv, sv0, "{name}: CRDT unchanged");
                    assert_eq!(v.doc_rev(), rev0, "{name}: doc_rev unchanged");
                    assert!(
                        !v.page().unwrap().can_undo(),
                        "{name}: undo stack unchanged"
                    );
                    assert_eq!(v.page_snapshot().unwrap().title(), title, "{name}");
                    assert!(v.preflight_renamed_title.is_none(), "{name}: no rename");
                } else {
                    assert!(result.is_ok(), "{name}: {result:?}");
                    assert_ne!(sv, sv0, "{name}: committed");
                    assert_eq!(v.doc_rev(), rev0 + 1, "{name}");
                    assert_eq!(v.page_snapshot().unwrap().title(), format!("{title}!"));
                }
            });
        }
    }

    #[test]
    fn edit_page_commits_single_undo_with_changed_blocks_and_rolls_back_on_error() {
        let session = open(1280, 800, PlaygroundOptions::default());
        let _ = session.frame();

        let (note_id, first_id, first_text) = session.view(|v, _| {
            let snap = v.page_snapshot().unwrap();
            let note = snap
                .root
                .as_ref()
                .unwrap()
                .children
                .iter()
                .find(|n| n.flavour == "affine:note")
                .unwrap();
            let first = &note.children[0];
            (
                note.id.clone(),
                first.id.clone(),
                text_content(first).unwrap_or("").to_string(),
            )
        });
        let (rev0, sv0) = session.view(|v, _| {
            (
                v.doc_rev(),
                v.page().unwrap().encode_state_vector_v1().unwrap(),
            )
        });

        // Partial mutation followed by Err must write 0 bytes and 0 undo steps.
        let nid = note_id.clone();
        let fid = first_id.clone();
        let failed = session.view(|v, cx| {
            v.edit_page(cx, move |page| {
                page.insert_text(&fid, "prop:text", 0, "PARTIAL ", 10)?;
                page.add_block(
                    "tmp-block",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "tmp".into(),
                    },
                    Some(&nid),
                    None,
                    10,
                )?;
                Err::<(), _>(DocError::InvalidState("abort batch".into()))
            })
        });
        assert!(matches!(
            failed,
            Err(EditRejected::Doc(DocError::InvalidState(_)))
        ));
        session.view(|v, _| {
            assert_eq!(v.doc_rev(), rev0);
            assert_eq!(v.page().unwrap().encode_state_vector_v1().unwrap(), sv0);
            assert!(!v.page().unwrap().can_undo());
        });

        // Successful compound edit across two blocks produces 1 commit and 1 Undo step.
        let nid = note_id.clone();
        let fid = first_id.clone();
        let edit = session
            .view(|v, cx| {
                v.edit_page(cx, move |page| {
                    page.insert_text(&fid, "prop:text", 0, "PREFIX ", 20)?;
                    page.add_block(
                        "added-p",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "added".into(),
                        },
                        Some(&nid),
                        None,
                        20,
                    )?;
                    Ok("ok-val")
                })
            })
            .unwrap();
        assert_eq!(edit.value, "ok-val");
        assert_eq!(
            edit.changed_blocks,
            vec!["added-p".to_string(), first_id.clone(), note_id.clone()]
        );

        session.view(|v, _| {
            assert_eq!(v.doc_rev(), rev0 + 1);
            let blocks = page_paragraph_ids(v);
            assert!(
                blocks
                    .iter()
                    .any(|(id, t)| id == &first_id && t == &format!("PREFIX {first_text}"))
            );
            assert!(blocks.iter().any(|(id, t)| id == "added-p" && t == "added"));

            let page = v.page_mut().unwrap();
            assert!(page.can_undo());
            assert!(page.undo().unwrap().is_some());
            assert!(!page.can_undo());
        });
        session.view(|v, cx| v.edit_document(cx, |_| {}));
        let blocks_after_undo = session.view(|v, _| page_paragraph_ids(v));
        assert!(blocks_after_undo.iter().all(|(id, _)| id != "added-p"));
        assert!(
            blocks_after_undo
                .iter()
                .any(|(id, t)| id == &first_id && t == &first_text)
        );
    }

    #[test]
    fn history_group_survives_caret_move_and_restores_initial_text_and_selection() {
        let session = open(1280, 800, PlaygroundOptions::default());
        let _ = session.frame();
        let (block, initial) = session.view(|view, _| page_paragraph_ids(view).remove(0));
        let group = HistoryGroupId::next();

        for (text, offset) in [("B", 1), ("C", 3)] {
            set_caret(&session, &block, offset);
            session.view(|view, cx| {
                view.edit_page_in_group(group, cx, |page| {
                    page.insert_text(&block, "prop:text", 0, text, 0).map(drop)
                })
                .unwrap();
            });
            session.advance_clock(Duration::from_millis(1000));
        }
        session.view(|view, _| {
            let page = view.page_mut().unwrap();
            assert_eq!(
                page.read_editable_text(&block).unwrap().0.plain,
                format!("CB{initial}")
            );
            let undo = page.undo().unwrap().unwrap();
            assert_eq!(page.read_editable_text(&block).unwrap().0.plain, initial);
            let selection = page
                .resolve_selection_snapshot(&undo.selection_meta.unwrap())
                .unwrap()
                .unwrap();
            assert_eq!(selection.focus, (block, 1));
            assert!(!page.can_undo());
        });
    }

    #[test]
    fn edit_page_preserves_reveal_restores_undo_selection_and_prunes_deleted_selection() {
        let session = open(1280, 800, PlaygroundOptions::default());
        let _ = session.frame();
        let (note_id, first_id, second_id) = session.view(|v, _| {
            let paras = page_paragraph_ids(v);
            let snap = v.page_snapshot().unwrap();
            let note = snap
                .root
                .as_ref()
                .unwrap()
                .children
                .iter()
                .find(|n| n.flavour == "affine:note")
                .unwrap();
            (note.id.clone(), paras[0].0.clone(), paras[1].0.clone())
        });

        // 1. Editing before caret preserves `editor.reveal == false`, shifts live selection,
        //    and stores pre-edit selection on the undo stack for Cmd/Ctrl+Z restoration.
        set_caret(&session, &first_id, 4);
        session.view(|v, _| v.editor.reveal = false);
        let fid = first_id.clone();
        session
            .view(|v, cx| {
                v.edit_page(cx, move |page| {
                    page.insert_text(&fid, "prop:text", 0, "AB", 10)?;
                    Ok(())
                })
            })
            .unwrap();
        session.view(|v, _| {
            assert!(!v.editor.reveal, "edit_page must preserve prev_reveal");
            let sel = v.editor.selection.as_ref().unwrap();
            assert_eq!(sel.focus.block_id, first_id);
            assert_eq!(sel.focus.offset(), 6);
            let undo = v.page_mut().unwrap().undo().unwrap().unwrap();
            let restored = v
                .page()
                .unwrap()
                .resolve_selection_snapshot(undo.selection_meta.as_ref().unwrap())
                .unwrap()
                .unwrap();
            assert_eq!(restored.anchor, (first_id.clone(), 4));
            assert_eq!(restored.focus, (first_id.clone(), 4));
        });

        // 2. Deleting the block under the current caret prunes the dangling selection cleanly.
        session.view(|v, cx| v.edit_document(cx, |_| {}));
        set_caret(&session, &second_id, 1);
        let sid = second_id.clone();
        let nid = note_id.clone();
        session
            .view(|v, cx| {
                v.edit_page(cx, move |page| {
                    page.delete_block_subtree(&nid, &sid, 20)?;
                    Ok(())
                })
            })
            .unwrap();
        session.view(|v, _| {
            assert!(
                v.editor.selection.is_none(),
                "deleted target block must prune editor.selection"
            );
        });

        // 3. Shortening text before the caret tracks the relative offset instead of clamping
        //    the stale offset to the new paragraph end ("Hello worl|d" -> "Hi |d" at offset 3).
        let fid = first_id.clone();
        session
            .view(|v, cx| {
                v.edit_page(cx, move |page| {
                    let len = page
                        .read_editable_text(&fid)?
                        .0
                        .plain
                        .encode_utf16()
                        .count();
                    page.splice_editable_text(&fid, &[(0..len, "Hello world")], 25)?;
                    Ok(())
                })
            })
            .unwrap();
        set_caret(&session, &first_id, 10);
        let fid = first_id.clone();
        session
            .view(|v, cx| {
                v.edit_page(cx, move |page| {
                    page.splice_editable_text(&fid, &[(0..10, "Hi ")], 30)?;
                    Ok(())
                })
            })
            .unwrap();
        session.view(|v, _| {
            assert_eq!(
                v.page()
                    .unwrap()
                    .read_editable_text(&first_id)
                    .unwrap()
                    .0
                    .plain,
                "Hi d"
            );
            let sel = v.editor.selection.as_ref().unwrap();
            assert_eq!(sel.focus.block_id, first_id);
            assert_eq!(sel.focus.offset(), 3);
        });
    }

    #[test]
    fn edit_page_preflights_title_change_and_aborts_on_directory_rejection() {
        struct TitleDirectory {
            accepts: bool,
            calls: Rc<RefCell<Vec<String>>>,
            current_title: Rc<RefCell<String>>,
        }

        impl WorkspaceDocDirectory for TitleDirectory {
            fn query_linked_docs(
                &self,
                _: &DocQueryRequest,
            ) -> Result<DocQueryPage, DirectoryError> {
                Ok(DocQueryPage::default())
            }

            fn rename_doc_title(
                &mut self,
                id: &EditorDocId,
                title: &str,
            ) -> Result<EditorDocSummary, DirectoryError> {
                self.calls.borrow_mut().push(title.to_string());
                if self.accepts {
                    let trimmed = title.trim().to_string();
                    *self.current_title.borrow_mut() = trimmed.clone();
                    Ok(EditorDocSummary {
                        id: id.clone(),
                        title: trimmed,
                        mode: EditorDocMode::Page,
                        updated_at_ms: 0,
                    })
                } else {
                    Err(DirectoryError::Other("title rejected".into()))
                }
            }

            fn create_linked_doc(
                &mut self,
                _: &str,
                _: EditorDocMode,
                _: Option<&str>,
            ) -> Result<EditorDocSummary, DirectoryError> {
                Err(DirectoryError::Other("creation disabled".into()))
            }

            fn has_create_intent(&self, _: &str) -> bool {
                false
            }

            fn is_create_intent_linked(&self, _: &str) -> bool {
                false
            }

            fn mark_create_intent_linked(&mut self, _: &str) {}
            fn mark_doc_root_registered(&mut self, _: &EditorDocId) {}
        }

        let open_title_session = |accepts: bool| {
            let session = open(1280, 800, PlaygroundOptions::default());
            let _ = session.frame();
            let calls = Rc::new(RefCell::new(Vec::new()));
            let current_title = Rc::new(RefCell::new(String::new()));
            let (root_id, old_title, sv0, rev0) = session.view(|v, _| {
                let snap = v.page_snapshot().unwrap();
                let root_id = snap.root.as_ref().unwrap().id.clone();
                let old_title = snap.title().to_string();
                let sv0 = v.page().unwrap().encode_state_vector_v1().unwrap();
                let rev0 = v.doc_rev();
                *current_title.borrow_mut() = old_title.clone();
                v.set_doc_directory(Box::new(TitleDirectory {
                    accepts,
                    calls: Rc::clone(&calls),
                    current_title: Rc::clone(&current_title),
                }));
                (root_id, old_title, sv0, rev0)
            });
            (session, calls, current_title, root_id, old_title, sv0, rev0)
        };

        for accepts in [false, true] {
            let (session, calls, current_title, root_id, old_title, sv0, rev0) =
                open_title_session(accepts);

            let rid = root_id.clone();
            let old_len = old_title.encode_utf16().count() as u64;
            let res = session.view(|v, cx| {
                v.edit_page(cx, move |page| {
                    page.remove_text(&rid, "prop:title", 0, old_len, 10)?;
                    page.insert_text(&rid, "prop:title", 0, "  Updated Title  ", 10)?;
                    Ok(())
                })
            });

            assert_eq!(calls.borrow().as_slice(), ["  Updated Title  "]);
            if accepts {
                let edit = res.expect("accepted title edit must commit");
                assert_eq!(edit.changed_blocks, vec![root_id.clone()]);
                session.view(|v, _| {
                    let page_id = v.active_doc_id().unwrap().to_string();
                    assert_eq!(
                        v.page_titles.get(&page_id).map(String::as_str),
                        Some("Updated Title")
                    );
                    assert_eq!(current_title.borrow().as_str(), "Updated Title");
                    assert!(v.preflight_renamed_title.is_none());
                    assert_eq!(v.doc_rev(), rev0 + 1);
                });
            } else {
                assert!(matches!(
                    res,
                    Err(EditRejected::Doc(DocError::InvalidState(_)))
                ));
                session.view(|v, _| {
                    assert_eq!(v.page().unwrap().encode_state_vector_v1().unwrap(), sv0);
                    assert_eq!(v.page_snapshot().unwrap().title(), old_title);
                    assert_eq!(current_title.borrow().as_str(), old_title);
                    assert!(v.preflight_renamed_title.is_none());
                    assert!(!v.page().unwrap().can_undo());
                    assert_eq!(v.doc_rev(), rev0);
                });
            }
        }

        // Pass-2 failure rolls back external directory title and leaves no stale preflight state.
        {
            let (session, calls, current_title, root_id, old_title, sv0, rev0) =
                open_title_session(true);

            let rid = root_id.clone();
            let old_len = old_title.encode_utf16().count() as u64;
            let pass = Rc::new(Cell::new(0usize));
            let res = session.view(|v, cx| {
                let pass = Rc::clone(&pass);
                v.edit_page(cx, move |page| {
                    let step = pass.get() + 1;
                    pass.set(step);
                    if step == 1 {
                        page.remove_text(&rid, "prop:title", 0, old_len, 10)?;
                        page.insert_text(&rid, "prop:title", 0, "Transient Title", 10)?;
                        Ok(())
                    } else {
                        Err(DocError::InvalidState("pass 2 rejected".into()))
                    }
                })
            });
            assert!(matches!(
                res,
                Err(EditRejected::Doc(DocError::InvalidState(_)))
            ));
            assert_eq!(
                calls.borrow().as_slice(),
                ["Transient Title", old_title.as_str()]
            );
            session.view(|v, _| {
                assert_eq!(current_title.borrow().as_str(), old_title);
                assert!(v.preflight_renamed_title.is_none());
                assert_eq!(v.page().unwrap().encode_state_vector_v1().unwrap(), sv0);
                assert_eq!(v.page_snapshot().unwrap().title(), old_title);
                assert!(!v.page().unwrap().can_undo());
                assert_eq!(v.doc_rev(), rev0);
            });
            let rid_follow = root_id.clone();
            session
                .view(|v, cx| {
                    v.edit_page(cx, move |page| {
                        page.remove_text(&rid_follow, "prop:title", 0, old_len, 20)?;
                        page.insert_text(&rid_follow, "prop:title", 0, "Final Title", 20)?;
                        Ok(())
                    })
                })
                .expect("subsequent valid edit must succeed after Pass-2 rollback");
            session.view(|v, _| {
                let page_id = v.active_doc_id().unwrap().to_string();
                assert_eq!(
                    v.page_titles.get(&page_id).map(String::as_str),
                    Some("Final Title")
                );
                assert_eq!(current_title.borrow().as_str(), "Final Title");
                assert!(v.preflight_renamed_title.is_none());
            });
        }

        // No-op commit performs zero directory mutations and leaves preflight state empty.
        {
            let (session, calls, current_title, _, old_title, sv0, rev0) = open_title_session(true);
            let edit = session
                .view(|v, cx| v.edit_page(cx, |_| Ok("noop")))
                .unwrap();
            assert_eq!(edit.value, "noop");
            assert!(edit.changed_blocks.is_empty());
            assert!(calls.borrow().is_empty());
            session.view(|v, _| {
                assert_eq!(current_title.borrow().as_str(), old_title);
                assert!(v.preflight_renamed_title.is_none());
                assert_eq!(v.page().unwrap().encode_state_vector_v1().unwrap(), sv0);
                assert!(!v.page().unwrap().can_undo());
                assert_eq!(v.doc_rev(), rev0);
            });
        }
    }

    #[test]
    fn edit_page_never_coalesces_with_typing_within_500ms_window() {
        let session = open(1280, 800, PlaygroundOptions::default());
        let _ = session.frame();
        let (first_id, initial) = session.view(|v, _| page_paragraph_ids(v)[0].clone());

        set_caret(&session, &first_id, 0);
        session.advance_clock(Duration::from_millis(100));
        type_text(&session, "A");

        session.advance_clock(Duration::from_millis(100));
        let fid = first_id.clone();
        let res = session
            .view(|v, cx| {
                v.edit_page(cx, move |page| {
                    page.insert_text(&fid, "prop:text", 1, "B", 200)?;
                    Ok(())
                })
            })
            .unwrap();
        assert_eq!(res.changed_blocks, vec![first_id.clone()]);

        session.advance_clock(Duration::from_millis(100));
        type_text(&session, "C");

        assert_eq!(
            session.view(|v, _| page_paragraph_ids(v)[0].1.clone()),
            format!("ABC{initial}")
        );

        // Three distinct undo steps even though all three edits happened inside 300ms (< 500ms).
        session.view(|v, _| {
            let page = v.page_mut().unwrap();
            assert!(page.undo().unwrap().is_some());
            assert_eq!(
                page.read_editable_text(&first_id).unwrap().0.plain,
                format!("AB{initial}")
            );
            assert!(page.undo().unwrap().is_some());
            assert_eq!(
                page.read_editable_text(&first_id).unwrap().0.plain,
                format!("A{initial}")
            );
            assert!(page.undo().unwrap().is_some());
            assert_eq!(page.read_editable_text(&first_id).unwrap().0.plain, initial);
            assert!(!page.can_undo());
        });
    }

    /// Latency baseline, not a gate: `cargo test --release -p playground --lib
    /// edit_page_replace_text_latency_on_10k_blocks -- --ignored --nocapture`.
    #[test]
    #[ignore = "release-mode latency baseline"]
    fn edit_page_replace_text_latency_on_10k_blocks() {
        const BLOCKS: usize = 10_000;
        const SAMPLES: usize = 100;
        let mut doc = crate::DocState::new("editing", 23).unwrap();
        doc.workspace
            .create_page(crate::HOME_PAGE_ID, "Editing", 0)
            .unwrap();
        let page = doc.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
        page.inner_mut()
            .begin_tx(y_octo::SessionTxOrigin::Untracked)
            .unwrap();
        let root = BlockSpec::Page {
            title: "Editing".into(),
        };
        page.add_block("root", root, None, None, 0).unwrap();
        let note = BlockSpec::Note { xywh: None };
        page.add_block("note", note, Some("root"), None, 0).unwrap();
        for i in 0..BLOCKS - 2 {
            let paragraph = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "An editable paragraph.".into(),
            };
            page.add_block(format!("p{i}"), paragraph, Some("note"), None, 0)
                .unwrap();
        }
        page.inner_mut().commit_tx().unwrap();

        let session = open(1280, 800, PlaygroundOptions::default());
        session.view(|v, cx| v.set_document(doc, cx));
        let _ = session.frame();
        let percentiles = |mut ms: Vec<f64>| {
            ms.sort_by(f64::total_cmp);
            let at = |q: f64| ms[((ms.len() - 1) as f64 * q).round() as usize];
            (at(0.5), at(0.95))
        };
        let (mut edit_ms, mut frame_ms) = (Vec::new(), Vec::new());
        for i in 0..SAMPLES {
            // Alternate the word, so each sample replaces 8 UTF-16 units with a new word.
            let word = if i % 2 == 0 { "changed!" } else { "editable" };
            session.advance_clock(Duration::from_millis(600));
            let start = ui::clock_now();
            let edit = session
                .view(|v, cx| {
                    v.edit_page(cx, move |page| {
                        page.splice_editable_text("p5000", &[(3..11, word)], 0)
                    })
                })
                .unwrap();
            edit_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(edit.changed_blocks, ["p5000"]);
            let _ = session.frame();
            frame_ms.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        let (edit_p50, edit_p95) = percentiles(edit_ms);
        let (frame_p50, frame_p95) = percentiles(frame_ms);
        println!(
            "{BLOCKS} blocks, {SAMPLES} edit_page splices of p5000: edit_page p50/p95 \
             {edit_p50:.3}/{edit_p95:.3} ms, edit_page + frame p50/p95 {frame_p50:.3}/{frame_p95:.3} ms"
        );
    }
}
