use blocksuite_editor::overlays::Presence;
use blocksuite_playground_doc::session::SelectionSnapshot;
use ui::Context;

use crate::PlaygroundView;

impl PlaygroundView {
    /// The editor typed an `@` into paragraph or list text: open the linked-doc menu on it.
    pub(crate) fn open_typed_linked_doc_menu(
        &mut self,
        block_id: String,
        at_offset: u64,
        cx: &mut Context<Self>,
    ) {
        if self.is_block_write_blocked(&block_id) {
            return;
        }
        let Some(position) = self.page().and_then(|page| {
            page.capture_selection_snapshot(&block_id, at_offset, &block_id, at_offset)
                .ok()
        }) else {
            return;
        };
        let now_ms = self.now_ms(cx);
        let intent_id = loop {
            let candidate = format!("at-{}", self.fresh_block_id());
            if !self.doc_directory().has_create_intent(&candidate) {
                break candidate;
            }
        };
        self.editor.linked_doc_trigger = Some((block_id.clone(), position, intent_id));
        let results = self.query_non_journal_docs("", None).unwrap_or_default();
        let menu = self.build_linked_doc_menu_state(
            block_id,
            None,
            at_offset as usize,
            String::new(),
            true,
            false,
            false,
            Presence::opening(now_ms),
            results,
            cx,
        );
        self.overlays.set_linked_doc_menu(Some(menu));
        cx.notify();
    }

    pub(in crate::overlays) fn typed_linked_doc(
        &self,
        block_id: &str,
        position: &SelectionSnapshot,
    ) -> Option<(u64, u64, String)> {
        let page = self.page()?;
        let resolved = page.resolve_selection_snapshot(position).ok()??;
        let at = resolved.anchor.1;
        if resolved.anchor.0 != block_id || resolved.focus.0 != block_id || resolved.focus.1 != at {
            return None;
        }
        let units: Vec<u16> = page
            .read_editable_text(block_id)
            .ok()?
            .0
            .plain
            .encode_utf16()
            .collect();
        if units.get(at as usize) != Some(&u16::from(b'@')) {
            return None;
        }
        if page
            .capture_selection_snapshot(block_id, at, block_id, at)
            .ok()?
            != *position
        {
            return None;
        }
        let (end, query) = self.typed_menu_query(block_id, at, &units)?;
        if query.contains('\n') || query.starts_with(char::is_whitespace) {
            return None;
        }
        Some((at, end, query))
    }

    /// Keeps an open typed `@` date picker synchronized with the document text.
    pub(crate) fn sync_linked_doc_date_picker_trigger(&mut self, cx: &Context<Self>) {
        let Some((block_id, table_cell, utf16_offset)) = self
            .overlays
            .linked_doc_date_picker()
            .filter(|picker| picker.query_in_document)
            .map(|picker| {
                (
                    picker.block_id.clone(),
                    picker.table_cell.clone(),
                    picker.utf16_offset,
                )
            })
        else {
            return;
        };
        let resolved_at = match table_cell {
            Some((row_id, col_id)) => self
                .typed_table_cell_linked_doc(&block_id, &row_id, &col_id, utf16_offset)
                .map(|(at, _, _)| at),
            None => self
                .editor
                .linked_doc_trigger
                .as_ref()
                .filter(|(b, _, _)| *b == block_id)
                .and_then(|(b, pos, _)| self.typed_linked_doc(b, pos))
                .map(|(at, _, _)| at as usize),
        };
        match resolved_at {
            Some(at) => {
                if let Some(picker) = self.overlays.linked_doc_date_picker_mut() {
                    picker.utf16_offset = at;
                }
            }
            None => {
                let now_ms = self.now_ms(cx);
                self.editor.linked_doc_trigger = None;
                self.overlays.close_linked_doc_date_picker(now_ms);
            }
        }
    }

    /// Keeps an open typed `@` linked-document menu synchronized with the document text.
    pub(crate) fn sync_linked_doc_trigger(&mut self, cx: &Context<Self>) {
        self.sync_linked_doc_date_picker_trigger(cx);
        if self
            .overlays
            .linked_doc_menu()
            .is_some_and(|m| m.table_cell.is_some())
        {
            self.sync_table_cell_linked_doc_trigger(cx);
            return;
        }
        let Some((menu_block, prev_query, prev_expanded, prev_m_exp, presence)) = self
            .overlays
            .linked_doc_menu()
            .filter(|m| m.query_in_document)
            .map(|m| {
                (
                    m.block_id.clone(),
                    m.query.clone(),
                    m.expanded,
                    m.members_expanded,
                    m.presence,
                )
            })
        else {
            return;
        };
        let typed = self
            .editor
            .linked_doc_trigger
            .as_ref()
            .filter(|(block_id, _, _)| *block_id == menu_block)
            .and_then(|(block_id, position, _)| self.typed_linked_doc(block_id, position));
        match typed {
            Some((at, _, query)) => {
                let same_q = prev_query.trim() == query.trim();
                if let Ok(results) = self.query_non_journal_docs(&query, None) {
                    let menu = self.build_linked_doc_menu_state(
                        menu_block,
                        None,
                        at as usize,
                        query,
                        true,
                        prev_expanded && same_q,
                        prev_m_exp && same_q,
                        presence,
                        results,
                        cx,
                    );
                    self.overlays.set_linked_doc_menu(Some(menu));
                }
            }
            None => {
                let now_ms = self.now_ms(cx);
                self.editor.linked_doc_trigger = None;
                self.overlays.close_linked_doc(now_ms);
            }
        }
    }

    /// Ensures `summary.id` exists in `self.state.workspace` (both root metadata and 4-block
    /// `0.27.5` child page structure) and broadcasts newly produced updates to `self.room`.
    pub(crate) fn ensure_workspace_page_and_broadcast(
        &mut self,
        summary: &crate::directory::EditorDocSummary,
        now_ms: u64,
    ) -> Result<(), crate::directory::DirectoryError> {
        let doc_id = summary.id.as_str();
        let root_exists = if self.state.workspace.page(doc_id).is_some()
            || self.page_titles.contains_key(doc_id)
        {
            self.state
                .workspace
                .list_pages_shared()
                .map(|pages| pages.iter().any(|p| p.id == doc_id))
                .unwrap_or(false)
        } else {
            false
        };
        let root_commit = if root_exists {
            None
        } else {
            match self
                .state
                .workspace
                .create_page(doc_id, &summary.title, now_ms as i64)
            {
                Ok(commit) => commit,
                Err(err) => {
                    return Err(crate::directory::DirectoryError::Other(err.to_string()));
                }
            }
        };

        let has_root_block = self
            .state
            .workspace
            .page(doc_id)
            .and_then(|page| page.read_page_snapshot().ok())
            .is_some_and(|snap| snap.root.is_some());
        let (page_res, page_commit, clear_res) = if has_root_block {
            (Ok(()), None, Ok(()))
        } else {
            match self.state.workspace.ensure_page(doc_id) {
                Ok(page) => {
                    let page_block = format!("page-{doc_id}");
                    let surface_block = format!("surface-{doc_id}");
                    let note_block = format!("note-{doc_id}");
                    let para_block = format!("para-{doc_id}");
                    match page.structural_edit(now_ms, |page| {
                        page.add_block(
                            &page_block,
                            blocksuite_playground_doc::schema::BlockSpec::Page {
                                title: summary.title.clone(),
                            },
                            None,
                            None,
                            now_ms,
                        )?;
                        page.add_block(
                            &surface_block,
                            blocksuite_playground_doc::schema::BlockSpec::Surface,
                            Some(&page_block),
                            None,
                            now_ms,
                        )?;
                        page.add_block(
                            &note_block,
                            blocksuite_playground_doc::schema::BlockSpec::Note {
                                xywh: Some("[0, 0, 800, 92]".to_string()),
                            },
                            Some(&page_block),
                            None,
                            now_ms,
                        )?;
                        page.add_block(
                            &para_block,
                            blocksuite_playground_doc::schema::BlockSpec::Paragraph {
                                paragraph_type:
                                    blocksuite_playground_doc::schema::ParagraphType::Text,
                                text: String::new(),
                            },
                            Some(&note_block),
                            None,
                            now_ms,
                        )?;
                        Ok(())
                    }) {
                        Ok(commit) => (Ok(()), commit, page.clear_undo_history()),
                        Err(err) => (Err(err), None, Ok(())),
                    }
                }
                Err(err) => (Err(err), None, Ok(())),
            }
        };

        if let Some(room) = &self.room {
            if let Some(commit) = root_commit {
                room.link
                    .send_binary(blocksuite_playground_doc::wire::RoomBinaryFrame::Doc {
                        doc_id: self.state.workspace.room().into(),
                        message: blocksuite_playground_doc::wire::DocMessage::Update(commit.update),
                    });
            }
            if let Some(commit) = page_commit {
                room.link
                    .send_binary(blocksuite_playground_doc::wire::RoomBinaryFrame::Doc {
                        doc_id: doc_id.to_string(),
                        message: blocksuite_playground_doc::wire::DocMessage::Update(commit.update),
                    });
            }
        }

        if let Err(err) = page_res {
            return Err(crate::directory::DirectoryError::Other(err.to_string()));
        }
        if let Err(err) = clear_res {
            return Err(crate::directory::DirectoryError::Other(err.to_string()));
        }

        self.doc_directory_mut()
            .mark_doc_root_registered(&summary.id);
        self.page_titles
            .insert(doc_id.to_string(), summary.title.clone());
        self.env_rev += 1;
        Ok(())
    }
}
