//! Layout cache, document refresh, and mode/scroll transitions for [`PlaygroundView`].

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};
use ui::{Motion, MotionCurve, Window};

pub(crate) fn extract_page_snippet(snap: &PageSnapshot) -> String {
    snap.root
        .as_ref()
        .map(|root| {
            let mut parts = Vec::new();
            for node in root.walk() {
                let text = match &node.content {
                    BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                        text.plain.trim()
                    }
                    BlockContent::Callout { text, .. } => text.plain.trim(),
                    _ => "",
                };
                if !text.is_empty() {
                    parts.push(text.replace("\r\n", " ").replace(['\r', '\n'], " "));
                    if parts.len() >= 2 {
                        break;
                    }
                }
            }
            parts.join(" ")
        })
        .unwrap_or_default()
}

use crate::{
    HOME_PAGE_ID, PILL_EDGELESS_X, PILL_PAGE_X, PILL_TRANSITION_MS, PlaygroundMode,
    PlaygroundTheme, PlaygroundView,
    block_flow::{FlowInput, FlowLayout, FormFactor},
    directory,
    room_client::RoomCommand,
    view_room::BlobFetchState,
};

/// The inputs of one cached page layout. Equation draft, database view state and table focus
/// are local to one block: they are not in `FlowInput::env_rev`, which every block hashes.
#[derive(Clone, PartialEq)]
pub(crate) struct LayoutKey {
    pub(crate) doc_rev: u64,
    pub(crate) draft_hash: u64,
    pub(crate) db_revision: u64,
    pub(crate) table_focus_hash: u64,
    pub(crate) images_rev: u64,
    pub(crate) members_key: (u64, u64),
    pub(crate) slots: crate::page_slots::PageSlotHeights,
    pub(crate) environment: LayoutEnvironment,
}

impl LayoutKey {
    pub(crate) fn matches_hover_revs(
        &self,
        (doc_rev, db_revision, env_rev): (u64, u64, u64),
    ) -> bool {
        self.doc_rev == doc_rev
            && self.db_revision == db_revision
            && self.environment.env_rev == env_rev
    }
}

/// The inputs that every block reads. A pass reuses unchanged blocks only while these are equal.
#[derive(Clone, PartialEq)]
pub(crate) struct LayoutEnvironment {
    width_bits: u32,
    theme: PlaygroundTheme,
    typography: crate::block_flow::EditorTypography,
    env_rev: u64,
    preview_rev: u64,
    is_rtl: bool,
    form_factor: FormFactor,
    pub(crate) phone_calendar_can_add: bool,
    default_code_line_numbers: Option<bool>,
    utc_offset_minutes: i32,
    local_day: i64,
    font_cache_key: (u64, usize),
    scale_factor_bits: u32,
    narrow_viewport: bool,
}

impl PlaygroundView {
    pub(crate) fn capture_reading_anchor(&mut self) {
        if self.reading_anchor.is_none() && self.scroll_y > 0.0 {
            self.reading_anchor = self.flow_layout().and_then(|layout| {
                layout
                    .blocks
                    .iter()
                    .find(|block| block.rect().bottom() > self.scroll_y)
                    .map(|block| (block.block_id.clone(), block.y - self.scroll_y))
            });
        }
    }

    /// Re-read the shown page from the workspace and bring images in line with the blobs.
    pub(crate) fn refresh_document(&mut self) {
        self.refresh_document_with_label_history(None);
    }

    pub(crate) fn refresh_document_with_label_history(
        &mut self,
        label_history_window: Option<&ui::Window>,
    ) {
        self.table_axis_ids.clear();
        self.drop_snapshot_holders_before_refresh();
        self.dirty_text = None;
        self.pending_flow_splice = None;
        let pages = self.state.workspace.list_pages_shared().ok();
        if let Some(ref pages) = pages {
            if !self
                .page_dir_sync
                .titles_unchanged(pages, &self.page_titles)
            {
                let titles: BTreeMap<String, String> = pages
                    .iter()
                    .map(|page| (page.id.clone(), page.title.clone()))
                    .collect();
                if titles != self.page_titles {
                    self.page_titles = titles;
                    self.env_rev += 1;
                }
            }
            let keep_current = self
                .page_id
                .as_deref()
                .is_some_and(|cur| pages.iter().any(|page| page.id == cur));
            if !keep_current {
                self.page_id = pages
                    .iter()
                    .find(|page| page.id == HOME_PAGE_ID)
                    .or(pages.first())
                    .map(|page| page.id.clone());
                self.bump_page_generation();
            }
        } else if self
            .page_id
            .as_deref()
            .is_some_and(|id| self.state.workspace.page(id).is_none())
        {
            self.page_id = None;
            self.bump_page_generation();
        }
        if let Some(full_width) = self.state.workspace.full_width_pages()
            && full_width != self.full_width_pages
        {
            self.full_width_pages = full_width;
            self.env_rev += 1;
        }
        self.snapshot = self
            .page_id
            .as_deref()
            .and_then(|id| self.state.workspace.page(id))
            .and_then(|page| page.read_page_snapshot_arc().ok())
            .filter(|snapshot| snapshot.root.is_some());
        self.doc_rev += 1;
        // Invalidate cached paint-only database hover so stale row_id/rects after Undo or remote
        // edits can never be painted or clicked while the pointer is stationary.
        self.database_hover.block_id = None;
        self.database_hover.target = None;
        self.database_hover.cursor = None;
        if let Some(pages) = pages
            && self.custom_doc_directory.is_none()
        {
            use blocksuite_editor::WorkspaceDocDirectory as _;
            let (next_gen, was_dirty, needs_dir_upsert) =
                self.page_dir_sync.prepare_sync(&pages, self.mode);
            if needs_dir_upsert {
                let mode = match self.mode {
                    PlaygroundMode::Page => directory::EditorDocMode::Page,
                    PlaygroundMode::Edgeless => directory::EditorDocMode::Edgeless,
                };
                let docs = pages.iter().map(|page| directory::EditorDocSummary {
                    id: directory::EditorDocId::new(&page.id),
                    title: page.title.clone(),
                    mode,
                    updated_at_ms: page
                        .updated_date
                        .filter(|&d| d > 0)
                        .unwrap_or(page.create_date),
                });
                self.default_doc_directory.retain_and_upsert_docs(docs);
            }
            self.page_dir_sync.finish_sync(next_gen, self.mode);

            for page in pages.iter() {
                let updated_ms = page
                    .updated_date
                    .filter(|&d| d > 0)
                    .unwrap_or(page.create_date);
                let is_active = self.page_id.as_deref() == Some(page.id.as_str());
                let current_rev = (!is_active)
                    .then(|| self.state.workspace.page(&page.id).map(|s| s.revision()))
                    .flatten();
                if !is_active
                    && !was_dirty
                    && current_rev.is_some()
                    && self.page_dir_sync.entries.get(&page.id).is_some_and(|e| {
                        e.has_snapshot
                            && e.title == page.title
                            && e.updated_at_ms == updated_ms
                            && e.page_rev == current_rev
                    })
                {
                    continue;
                }
                let doc_id = directory::EditorDocId::new(&page.id);
                let cached_preview = self.default_doc_directory.doc_preview(&doc_id);
                if is_active {
                    self.default_doc_directory.clear_doc_snapshot(&page.id);
                    self.page_dir_sync.upsert(
                        &page.id,
                        None,
                        &page.title,
                        updated_ms,
                        false,
                        next_gen,
                    );
                    if let Some(snap) = self.snapshot.as_deref() {
                        let snippet = extract_page_snippet(snap);
                        let next_rev =
                            cached_preview.map_or(1, |prev| prev.revision.wrapping_add(1));
                        self.default_doc_directory.upsert_preview(
                            doc_id,
                            directory::EditorDocPreview {
                                title: page.title.clone(),
                                snippet,
                                updated_at_ms: updated_ms,
                                revision: next_rev,
                            },
                        );
                    }
                    continue;
                }
                if let Some(snap) = self
                    .state
                    .workspace
                    .page(&page.id)
                    .and_then(|s| s.read_page_snapshot_arc().ok())
                {
                    let snippet = extract_page_snippet(&snap);
                    let next_rev = match cached_preview {
                        Some(prev)
                            if prev.title == page.title
                                && prev.snippet == snippet
                                && prev.updated_at_ms == updated_ms
                                && self.default_doc_directory.doc_snapshot(&doc_id).as_deref()
                                    == Some(snap.as_ref()) =>
                        {
                            prev.revision
                        }
                        Some(prev) => {
                            self.env_rev += 1;
                            prev.revision.wrapping_add(1)
                        }
                        None => 1,
                    };
                    self.default_doc_directory.upsert_preview(
                        doc_id.clone(),
                        directory::EditorDocPreview {
                            title: page.title.clone(),
                            snippet,
                            updated_at_ms: updated_ms,
                            revision: next_rev,
                        },
                    );
                    self.default_doc_directory.upsert_snapshot(doc_id, snap);
                    self.page_dir_sync.upsert(
                        &page.id,
                        current_rev,
                        &page.title,
                        updated_ms,
                        true,
                        next_gen,
                    );
                } else {
                    self.page_dir_sync.upsert(
                        &page.id,
                        None,
                        &page.title,
                        updated_ms,
                        false,
                        next_gen,
                    );
                }
            }
        }
        self.edgeless_refresh_label_editor_from_snapshot(label_history_window);
        self.sync_table_cell_from_snapshot();
        self.sync_caption_editor_from_snapshot();
        self.sync_database_authoring_from_snapshot();
        self.sync_database_record_sheet_from_snapshot();

        self.refresh_blob_references();
        let pdf_attachments = self.active_pdf_attachments();
        self.refresh_pdf_previews(&pdf_attachments);
        if self.pdf_viewer.is_open() {
            self.refresh_pdf_viewer_pages();
        }
    }

    pub(crate) fn refresh_blob_references(&mut self) {
        let cache_key = self
            .snapshot
            .as_deref()
            .filter(|snap| snap.root.is_some())
            .and_then(PageSnapshot::root_content_summary)
            .filter(|summary| summary.preview_host_blocks == 0)
            .map(|summary| (self.page_generation(), summary.blob_rev));
        let referenced: BTreeSet<String> =
            if cache_key.is_some() && self.last_blob_ref_key == cache_key {
                self.audio
                    .referenced_media_sources()
                    .map(|(source, _)| source.to_owned())
                    .collect()
            } else {
                let directory = self
                    .custom_doc_directory
                    .as_deref()
                    .unwrap_or(&self.default_doc_directory);
                let refs = self
                    .audio
                    .refresh_snapshot_refs(self.snapshot.as_deref(), directory, &self.flow)
                    .keys()
                    .cloned()
                    .collect();
                self.last_blob_ref_key = cache_key;
                refs
            };
        // Fetches of blobs the page no longer references stop. An ordinary document
        // update never restarts a fetch that is already tracked.
        if referenced.is_empty() {
            self.blob_fetches.clear();
        } else if !self.blob_fetches.is_empty() {
            self.blob_fetches
                .retain(|source_id, _| referenced.contains(source_id));
        }
        self.images.reconcile(&referenced);
        for source_id in referenced {
            let kinds = self.audio.blob_ref_kinds_for(&source_id);
            let track_image = !(kinds.by_audio && !kinds.by_image);
            if let Some(bytes) = self.state.blobs.get(&source_id).cloned() {
                if (self.blob_fetches.remove(&source_id).is_some()
                    || self.images.needs_decode(&source_id))
                    && track_image
                {
                    self.images.decode_into_slot(source_id, &bytes);
                }
            } else if let Some(room) = &self.room
                && !self.blob_fetches.contains_key(&source_id)
            {
                self.blob_fetches.insert(
                    source_id.clone(),
                    BlobFetchState {
                        in_flight: true,
                        ..BlobFetchState::default()
                    },
                );
                room.link.send(RoomCommand::FetchBlob(source_id));
            } else if self.room.is_none() && !self.images.host_manages_blobs() {
                if kinds.by_audio {
                    self.audio
                        .on_blob_changed(&source_id, crate::overlays::AudioHostBlobStatus::Missing);
                }
                if track_image
                    && !matches!(
                        self.images.get(&source_id),
                        Some(crate::block_flow::ImageSlot::Loading(_))
                    )
                {
                    self.images.mark_missing(source_id);
                }
            }
        }
    }

    pub(crate) fn target_pill_x(mode: PlaygroundMode) -> f64 {
        match mode {
            PlaygroundMode::Page => PILL_PAGE_X,
            PlaygroundMode::Edgeless => PILL_EDGELESS_X,
        }
    }

    pub(crate) fn indicator_x(&self, now_ms: f64) -> f64 {
        match self.pill_motion {
            Some(motion) => motion.value_at(now_ms),
            None => Self::target_pill_x(self.mode),
        }
    }

    pub fn set_mode(
        &mut self,
        target: PlaygroundMode,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) {
        if self.mode == target {
            return;
        }
        let now_ms = self.now_ms(cx);
        let current_x = self.indicator_x(now_ms);
        self.apply_mode_switch_cleanup(target, Some(window), cx);
        self.pill_motion = Some(Motion::new(
            current_x,
            Self::target_pill_x(target),
            MotionCurve::EaseInOutCubic,
            now_ms,
            PILL_TRANSITION_MS,
        ));
        cx.notify();
    }

    /// Check for math once per page and revision. Reuse the result on subsequent frames.
    pub(crate) fn snapshot_has_math_cached(&mut self, snapshot: &PageSnapshot) -> bool {
        match &self.flow.has_math_cache {
            Some((page_id, rev, has_math)) if *page_id == self.page_id && *rev == self.doc_rev => {
                *has_math
            }
            _ => {
                #[cfg(test)]
                tests::MATH_WALKS.set(tests::MATH_WALKS.get() + 1);
                let has_math = self.flow.page_has_math(snapshot, self.doc_directory());
                self.flow.has_math_cache = Some((self.page_id.clone(), self.doc_rev, has_math));
                has_math
            }
        }
    }

    /// Carries the math memo across a text edit of one block that moved the document from
    /// `prev_rev` to the current revision, given whether the block held math before and after
    /// the edit. A block that lost its math may have held the last formula, so the memo is
    /// dropped and the next frame walks the document again.
    pub(crate) fn advance_math_cache(&mut self, prev_rev: u64, old_has: bool, new_has: bool) {
        self.flow.has_math_cache = match self.flow.has_math_cache.take() {
            Some((page_id, rev, has_math))
                if page_id == self.page_id && rev == prev_rev && !(old_has && !new_has) =>
            {
                Some((page_id, self.doc_rev, has_math || new_has))
            }
            _ => None,
        };
    }

    pub(crate) fn ensure_layout(&mut self, width: f32, window: &Window) -> Option<Rc<FlowLayout>> {
        use std::hash::{Hash, Hasher};

        let snapshot = self.snapshot.clone()?;
        let is_rtl = window.layout_direction().is_rtl();
        let (now_ms, utc_offset_minutes) = self.local_calendar_clock();
        let local_day =
            (now_ms.saturating_add(i64::from(utc_offset_minutes) * 60_000)).div_euclid(86_400_000);
        let equation_draft = self
            .overlays
            .equation_editor()
            .map(|editor| match &editor.target {
                crate::overlays::EquationTarget::Block { block_id } => {
                    crate::block_flow::EquationDraft::Block {
                        block_id: block_id.clone(),
                        latex: editor.committed_draft().to_string(),
                    }
                }
                crate::overlays::EquationTarget::Inline {
                    block_id,
                    utf16_offset,
                } => crate::block_flow::EquationDraft::Inline {
                    block_id: block_id.clone(),
                    utf16_offset: *utf16_offset,
                    latex: editor.committed_draft().to_string(),
                },
            });
        // An equation draft or a code preview already follows every preview result, so the
        // document is not walked for math.
        let has_math = equation_draft.is_none()
            && self.flow.code_preview_blocks.is_empty()
            && self.snapshot_has_math_cached(&snapshot);
        self.sync_audio_host_env();
        let focused_table = (!self.table_is_readonly())
            .then(|| self.table_cell.as_ref().map(|c| c.block_id.as_str()))
            .flatten();
        let preview_rev = crate::block_flow::document_preview_revision(
            has_math,
            equation_draft.as_ref(),
            &self.flow.code_preview_blocks,
        )
        .wrapping_add(self.pdf_viewer.preview_rev);
        fn hash_of(value: impl Hash) -> u64 {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            value.hash(&mut h);
            h.finish()
        }
        let (draft_hash, table_focus_hash) = (hash_of(&equation_draft), hash_of(focused_table));
        let key = LayoutKey {
            doc_rev: self.doc_rev,
            draft_hash,
            db_revision: self.flow.database_state.revision(),
            table_focus_hash,
            images_rev: self.images.rev(),
            members_key: (self.doc_dir_gen, self.doc_directory().members_revision()),
            slots: self.page_slots.heights(width),
            environment: LayoutEnvironment {
                width_bits: width.to_bits(),
                theme: self.theme,
                typography: self.editor_typography.clone(),
                env_rev: self.env_rev,
                preview_rev,
                is_rtl,
                form_factor: self.form_factor,
                phone_calendar_can_add: self.form_factor == FormFactor::Phone
                    && !self.is_database_write_readonly(),
                default_code_line_numbers: self.default_code_line_numbers,
                utc_offset_minutes,
                local_day,
                font_cache_key: window.text_system().font_cache_key(),
                scale_factor_bits: window.scale_factor().to_bits(),
                narrow_viewport: f32::from(window.viewport_size().width)
                    <= crate::block_flow::NARROW_VIEWPORT,
            },
        };
        if let Some((cached, layout)) = &self.layout
            && *cached == key
        {
            self.pending_flow_splice = None;
            let _ = self.images.take_dirty_sources();
            return Some(layout.clone());
        }
        let dirty_sources = self.images.take_dirty_sources();
        let (text_preedit, range_loc) = match self.body_text_preedit_with_range() {
            Some((preedit, range_loc)) => (Some(preedit), range_loc),
            None => (None, None),
        };
        let patched = text_preedit
            .is_none()
            .then(|| self.preedit_snapshot_rc())
            .flatten();
        let shown = match (&text_preedit, &patched) {
            (Some(preedit), _) if !preedit.hidden_blocks.is_empty() => {
                crate::editor_session::ShownPreedit::Range {
                    block_id: preedit.block_id.clone(),
                    hidden: preedit.hidden_blocks.clone(),
                }
            }
            (Some(preedit), _) => {
                crate::editor_session::ShownPreedit::Block(preedit.block_id.clone())
            }
            (None, Some(_)) => crate::editor_session::ShownPreedit::Page,
            (None, None) => crate::editor_session::ShownPreedit::None,
        };
        let snapshot = patched.unwrap_or(snapshot);
        self.flow.database_state.mobile_readonly = self.database_readonly;
        self.flow.database_state.write_readonly = self.is_database_write_readonly();
        self.flow.database_state.clock_ms = now_ms;
        let offset_at = self.utc_offset_resolver();
        let doc_dir = self
            .custom_doc_directory
            .as_deref()
            .unwrap_or(&self.default_doc_directory);
        let flow_input = FlowInput {
            typography: Some(self.editor_typography.clone()),
            snapshot: &snapshot,
            width,
            theme: self.theme,
            page_titles: &self.page_titles,
            images: &self.images,
            pdf_previews: Some(&self.pdf_previews),
            doc_directory: Some(doc_dir),
            equation_draft: equation_draft.as_ref(),
            env_rev: self.env_rev,
            direction: window.layout_direction(),
            locale: self.locale,
            form_factor: self.form_factor,
            default_code_line_numbers: self.default_code_line_numbers,
            utc_offset_minutes,
            utc_offset_at: Some(&offset_at),
        };

        let images_untracked = self
            .layout
            .as_ref()
            .is_some_and(|(old, _)| old.images_rev != key.images_rev)
            && dirty_sources.is_none();
        let images_only = dirty_sources.is_some()
            && self.layout.as_ref().is_some_and(|(old, _)| {
                old.doc_rev == key.doc_rev
                    && old.draft_hash == key.draft_hash
                    && old.db_revision == key.db_revision
                    && old.table_focus_hash == key.table_focus_hash
                    && old.members_key == key.members_key
                    && old.slots == key.slots
                    && old.environment == key.environment
                    && self.flow.focused_table_block.as_deref() == focused_table
                    && self.dirty_text.as_ref().is_some_and(BTreeSet::is_empty)
            });
        let (img_dirty, can_fast_patch) = match dirty_sources {
            Some(ref sources)
                if !sources.is_empty()
                    && (images_only
                        || self
                            .layout
                            .as_ref()
                            .is_some_and(|(old, _)| old.environment == key.environment)) =>
            {
                crate::block_flow::collect_image_affected_blocks(&snapshot, Some(doc_dir), sources)
            }
            _ => (BTreeSet::new(), false),
        };
        // The bodies that a refused image patch or in-place replacement laid out count in the
        // `laid_out` of the page pass that reuses them.
        let mut refused = 0;
        if images_only
            && can_fast_patch
            && let Some((_, old_layout)) = self.layout.as_ref()
        {
            match self
                .flow
                .relayout_image_blocks(old_layout, &flow_input, &img_dirty, window)
            {
                Ok(patched) => {
                    self.active_note_flow.invalidate();
                    let layout = Rc::new(patched);
                    self.layout = Some((key, layout.clone()));
                    return Some(layout);
                }
                Err(laid_out) => refused = laid_out,
            }
        }

        let had_preedit = !matches!(
            self.shown_preedit,
            crate::editor_session::ShownPreedit::None
        );
        let can_hide_range = matches!(
            (&self.shown_preedit, &shown),
            (
                crate::editor_session::ShownPreedit::None,
                crate::editor_session::ShownPreedit::Range { .. }
            )
        ) && self.dirty_text.as_ref().is_some_and(BTreeSet::is_empty)
            && self.pending_flow_splice.is_none();
        crate::editor_session::ShownPreedit::advance(
            &mut self.shown_preedit,
            shown,
            &mut self.dirty_text,
        );
        let old = self.layout.as_ref().map(|(old, _)| old);
        let same_environment = old.is_some_and(|old| {
            old.environment == key.environment
                && old.slots.title.is_some() == key.slots.title.is_some()
        });
        let mut dirty = refine_dirty_blocks(
            self.dirty_text.take(),
            same_environment && !images_untracked,
            old,
            &key,
            equation_draft.as_ref(),
            &self.flow,
        );
        // Also relayout dirty database blocks and tables whose focus changed.
        let mut db_dirty = self.flow.database_state.take_dirty_blocks();
        if self.flow.focused_table_block.as_deref() != focused_table {
            db_dirty.extend(self.flow.focused_table_block.take());
            self.flow.focused_table_block = focused_table.map(str::to_string);
            db_dirty.extend(self.flow.focused_table_block.clone());
        }
        let extra_dirty = images_untracked || !db_dirty.is_empty() || !img_dirty.is_empty();
        if let Some(set) = &mut dirty {
            set.append(&mut db_dirty);
            set.extend(img_dirty);
        }
        self.active_note_flow.invalidate();
        let splice_hint = self.pending_flow_splice.take();
        let previous = self.layout.take().filter(|(old, _)| old.slots == key.slots);
        let preedit_hide_range = can_hide_range
            .then_some(range_loc.as_ref())
            .flatten()
            .map(|(parent_id, slot)| (parent_id.as_str(), *slot));
        if let Some(layout) = crate::layout_splice::try_reuse_or_splice_layout(
            &mut self.flow,
            self.doc_epoch,
            dirty.as_ref(),
            splice_hint,
            previous,
            &key,
            &flow_input,
            window,
            text_preedit.as_ref(),
            had_preedit
                || !matches!(
                    self.shown_preedit,
                    crate::editor_session::ShownPreedit::None
                ),
            preedit_hide_range,
            extra_dirty,
            &mut refused,
        ) {
            self.dirty_text = Some(BTreeSet::new());
            self.layout = Some((key, layout.clone()));
            return Some(layout);
        }
        let mut layout = self.flow.layout_with_title_slot(
            &flow_input,
            window,
            dirty.as_ref(),
            key.slots.title,
            key.environment.phone_calendar_can_add,
            text_preedit.as_ref(),
        );
        key.slots.make_room(&mut layout);
        layout.stats.laid_out += refused;
        layout.stats.reused = layout.stats.reused.saturating_sub(refused);
        let layout = Rc::new(layout);
        self.dirty_text = Some(BTreeSet::new());
        self.layout = Some((key, layout.clone()));
        Some(layout)
    }
}

fn refine_dirty_blocks(
    dirty_text: Option<BTreeSet<String>>,
    can_reuse: bool,
    old: Option<&LayoutKey>,
    key: &LayoutKey,
    equation_draft: Option<&crate::block_flow::EquationDraft>,
    flow: &crate::block_flow::BlockFlow,
) -> Option<BTreeSet<String>> {
    let mut dirty = dirty_text.filter(|_| can_reuse);
    if can_reuse
        && old.is_some_and(|o| o.members_key != key.members_key)
        && (dirty.is_some()
            || old.is_some_and(|o| o.doc_rev == key.doc_rev && o.draft_hash == key.draft_hash))
    {
        dirty
            .get_or_insert_with(BTreeSet::new)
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

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use ui::{AppContext, Context};
    use y_octo::{Any, TextAttributes};

    use super::*;
    use crate::room_client::DocState;

    thread_local! {
        pub(super) static MATH_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    const PARAGRAPHS: usize = 10_000;

    type Commit = y_octo::SessionCommit<blocksuite_playground_doc::session::SelectionSnapshot>;

    /// `paragraphs` plain paragraphs `p<i>`, then the plain paragraphs `m1` and `m2`.
    fn plain_page(paragraphs: usize) -> DocState {
        let mut state = DocState::new("math-memo", 21).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Page", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        let root = BlockSpec::Page {
            title: "Page".into(),
        };
        page.add_block("root", root, None, None, 1).unwrap();
        let note = BlockSpec::Note { xywh: None };
        page.add_block("note", note, Some("root"), None, 2).unwrap();
        let ids = (0..paragraphs).map(|i| format!("p{i}"));
        for id in ids.chain(["m1".to_string(), "m2".to_string()]) {
            let spec = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "x y".into(),
            };
            page.add_block(&id, spec, Some("note"), None, 3).unwrap();
        }
        state
    }

    fn surface_ref_page(paragraphs: usize) -> DocState {
        let mut state = plain_page(paragraphs);
        let host = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        host.add_block(
            "ref",
            BlockSpec::SurfaceRef {
                reference: "frame-b".into(),
                ref_flavour: "affine:frame".into(),
                caption: String::new(),
            },
            Some("note"),
            Some(0),
            5,
        )
        .unwrap();
        for id in ["board", "synced", "vertical"] {
            state.workspace.create_page(id, id, 1).unwrap();
            let page = state.workspace.ensure_page(id).unwrap();
            page.add_block("root", BlockSpec::Page { title: id.into() }, None, None, 1)
                .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note {
                    xywh: Some("[10,10,500,500]".into()),
                },
                Some("root"),
                None,
                2,
            )
            .unwrap();
        }
        let board = state.workspace.page_mut("board").unwrap();
        board
            .add_block("surface", BlockSpec::Surface, Some("root"), None, 3)
            .unwrap();
        board
            .add_block(
                "frame-b",
                BlockSpec::Frame {
                    title: "Board".into(),
                    xywh: Some("[0,0,600,550]".into()),
                    presentation_index: None,
                },
                Some("surface"),
                None,
                4,
            )
            .unwrap();
        board
            .add_block(
                "sync-card",
                BlockSpec::EmbedSyncedDoc {
                    page_id: "synced".into(),
                    caption: String::new(),
                },
                Some("note"),
                None,
                5,
            )
            .unwrap();
        board
            .add_block(
                "vertical-card",
                BlockSpec::EmbedLinkedDoc {
                    page_id: "vertical".into(),
                    style: "vertical".into(),
                    caption: String::new(),
                },
                Some("note"),
                None,
                5,
            )
            .unwrap();
        let synced = state.workspace.page_mut("synced").unwrap();
        synced
            .add_block(
                "loop",
                BlockSpec::EmbedSyncedDoc {
                    page_id: "board".into(),
                    caption: String::new(),
                },
                Some("note"),
                None,
                5,
            )
            .unwrap();
        state
    }

    fn add_preview_image(page: &mut PageDocSession, source: &str) {
        page.add_block(
            "image",
            BlockSpec::Image {
                source_id: source.into(),
                caption: String::new(),
                width: 40.0,
                height: 20.0,
                xywh: None,
            },
            Some("note"),
            Some(0),
            6,
        )
        .unwrap();
    }

    fn preview_frame(
        app: &ui::ApplicationHandle,
        win: ui::WindowHandle<PlaygroundView>,
        headless: &ui::HeadlessWindow,
    ) -> image::RgbaImage {
        headless.request_frame();
        app.update(|cx| {
            win.update(cx, |_, w, _| w.render_to_image().unwrap())
                .unwrap()
        })
    }

    #[test]
    fn a_page_opened_at_the_window_size_is_laid_out_once() {
        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let window = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::new(cx);
                        view.set_document(plain_page(3), cx);
                        view
                    })
                })
            })
            .unwrap();
        let shown = || {
            app.update(|cx| {
                window
                    .update(cx, |view, _, _| view.layout.as_ref().unwrap().1.clone())
                    .unwrap()
            })
        };
        let first = shown();
        assert_eq!(first.stats.laid_out, first.blocks.len());

        // A browser reports the size of the canvas only after the first frame.
        app.update(|cx| {
            window
                .update(cx, |_, window, _| {
                    window.resize(ui::size(ui::px(1280.0), ui::px(800.0)));
                })
                .unwrap();
        });
        platform.run_until_parked();
        platform.windows()[0].request_frame();
        assert!(Rc::ptr_eq(&first, &shown()));
    }

    #[test]
    fn cross_document_surface_ref_decodes_projected_images_on_cold_open_and_releases_pending_work()
    {
        use crate::{block_flow::ImageSlot, image_cache::TestDecodeHooks};
        use std::sync::Arc;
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
        let hooks = Arc::new(TestDecodeHooks::default());
        let gates: Vec<_> = (0..3).map(|_| hooks.push_gate()).collect();
        let mut state = surface_ref_page(0);
        let headless = platform.windows().into_iter().next().unwrap();
        let sources = ["board-image", "synced-image", "vertical-image"];
        let colors = [[200, 20, 40, 255], [20, 190, 32, 255], [30, 63, 210, 255]];
        let mut pngs = Vec::new();
        for ((doc, source), color) in ["board", "synced", "vertical"]
            .into_iter()
            .zip(sources)
            .zip(colors)
        {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(8, 4, image::Rgba(color))
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            let png = Arc::new(png.into_inner());
            add_preview_image(state.workspace.page_mut(doc).unwrap(), source);
            state.blobs.insert(source.into(), png.clone());
            pngs.push(png);
        }
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.images.set_test_decode_hooks(Some(hooks));
                view.set_document(state, cx);
                assert_eq!(view.active_page_id(), Some(HOME_PAGE_ID));
                assert_eq!(
                    view.referenced_image_sources().collect::<BTreeSet<_>>(),
                    BTreeSet::from(sources)
                );
                for source in sources {
                    assert!(
                        matches!(view.images.get(source), Some(ImageSlot::Loading(_))),
                        "{source}"
                    );
                    assert!(view.images.has_pending_local_decode(source), "{source}");
                }
            })
            .unwrap()
        });
        platform.run_until_parked();
        let pending_frame = preview_frame(&app, win, &headless);
        let pending = app.update(|cx| {
            win.update(cx, |view, _, _| view.flow_layout().unwrap())
                .unwrap()
        });
        for color in colors {
            assert!(
                !pending_frame.pixels().any(|pixel| pixel.0 == color),
                "{color:?}"
            );
        }
        for gate in gates {
            let _ = gate.send(());
        }
        platform.run_until_parked();
        let ready_frame = preview_frame(&app, win, &headless);
        for color in colors {
            assert!(
                ready_frame.pixels().any(|pixel| pixel.0 == color),
                "{color:?}"
            );
        }
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let ready = view.flow_layout().unwrap();
                assert!(!Rc::ptr_eq(
                    &pending.block("ref").unwrap().body,
                    &ready.block("ref").unwrap().body
                ));
                view.set_embedded_image_blobs(
                    [("synced-image".into(), std::task::Poll::Pending)],
                    cx,
                );
                assert!(matches!(
                    view.images.get("synced-image"),
                    Some(ImageSlot::Loading(_))
                ));
                let requested = Rc::new(std::cell::Cell::new(false));
                let sent = requested.clone();
                let (_, events) = async_channel::unbounded();
                view.room = Some(crate::view_room::RoomRuntime {
                    config: crate::room_client::RoomConfig::new("surface-refs", None),
                    protocol: crate::room_client::RoomProtocol::new("surface-refs"),
                    link: crate::room_client::RoomLink::from_parts(events, move |command| {
                        if matches!(command, RoomCommand::FetchBlob(source) if source == "synced-image") {
                            sent.set(true);
                        }
                    }),
                    error: None,
                });
                view.refresh_document();
                assert!(requested.get());
                assert!(view.blob_fetches.contains_key("synced-image"));
                view.edit_document(cx, |state| {
                    state
                        .workspace
                        .page_mut(HOME_PAGE_ID)
                        .unwrap()
                        .delete_block_subtree("note", "ref", 7)
                        .unwrap();
                });
                assert_eq!(view.referenced_image_sources().count(), 0);
                assert!(!view.blob_fetches.contains_key("synced-image"));
                view.handle_room_event(crate::room_client::RoomEvent::Blob {
                    source_id: "synced-image".into(),
                    bytes: Some(pngs[1].as_ref().clone()),
                }, cx);
                assert!(view.document().blobs.contains_key("synced-image"));
                assert!(view.images.get("synced-image").is_none());
                assert!(!view.images.has_pending_local_decode("synced-image"));
            })
            .unwrap()
        });
    }

    #[test]
    fn cross_document_surface_ref_math_wakes_the_page_and_preserves_single_block_text_layout() {
        use crate::block_flow::{
            MathPreviewProvider, MathRenderResult, MathRenderSlot, bump_latex_formula_revision,
            notify_preview_wakeup, register_math_preview_provider, rgba_pixels_to_render_image,
        };
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        const FORMULA: &str = "x_{surface-ref}+3";

        struct AsyncMath {
            ready: AtomicBool,
            slot: MathRenderSlot,
        }
        impl MathPreviewProvider for AsyncMath {
            fn render_math(
                &self,
                latex: &str,
                _: bool,
                _: f32,
                _: ui::Hsla,
                _: f32,
            ) -> MathRenderResult {
                if latex == FORMULA && self.ready.load(Ordering::Relaxed) {
                    MathRenderResult::Ready(self.slot.clone())
                } else {
                    MathRenderResult::Pending
                }
            }
        }
        struct ResetMath;
        impl Drop for ResetMath {
            fn drop(&mut self) {
                register_math_preview_provider(None);
            }
        }

        let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _audio_lock = crate::overlays::tests_audio_block::AUDIO_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ResetMath;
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
        let headless = platform.windows().into_iter().next().unwrap();
        let color = [37, 199, 149, 255];
        let provider = Arc::new(AsyncMath {
            ready: AtomicBool::new(false),
            slot: MathRenderSlot {
                image: rgba_pixels_to_render_image(2, 1, &color.repeat(2)).unwrap(),
                width_pt: 48.0,
                ascent_pt: 20.0,
                descent_pt: 4.0,
            },
        });
        register_math_preview_provider(Some(provider.clone()));
        let mut state = surface_ref_page(4096);
        state
            .workspace
            .page_mut("board")
            .unwrap()
            .add_block(
                "equation",
                BlockSpec::Latex {
                    latex: FORMULA.into(),
                },
                Some("note"),
                Some(0),
                6,
            )
            .unwrap();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.set_document(state, cx);
                let snapshot = view.snapshot.clone().unwrap();
                assert!(!crate::block_flow::snapshot_has_math(&snapshot));
                assert!(view.snapshot_has_math_cached(&snapshot));
            })
            .unwrap()
        });
        let pending = preview_frame(&app, win, &headless);
        assert!(!pending.pixels().any(|pixel| pixel.0 == color));
        let original = app.update(|cx| {
            win.update(cx, |view, w, _| {
                let width = view.flow_layout().unwrap().width;
                let original = view.ensure_layout(width, w).unwrap();
                let preview_rev = view.layout.as_ref().unwrap().0.environment.preview_rev;
                bump_latex_formula_revision("unrelated_{surface-ref}");
                let unchanged = view.ensure_layout(width, w).unwrap();
                assert_ne!(
                    view.layout.as_ref().unwrap().0.environment.preview_rev,
                    preview_rev
                );
                assert_eq!(unchanged.stats.laid_out, 0);
                assert!(Rc::ptr_eq(
                    &original.block("ref").unwrap().body,
                    &unchanged.block("ref").unwrap().body
                ));
                original
            })
            .unwrap()
        });
        provider.ready.store(true, Ordering::Relaxed);
        bump_latex_formula_revision(FORMULA);
        notify_preview_wakeup();
        platform.run_until_parked();
        let hot_frame = preview_frame(&app, win, &headless);
        assert!(hot_frame.pixels().any(|pixel| pixel.0 == color));
        let hot = app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let hot = view.flow_layout().unwrap();
                assert_eq!(hot.stats.laid_out, 1);
                view.flow = crate::block_flow::BlockFlow::new();
                view.layout = None;
                cx.notify();
                hot
            })
            .unwrap()
        });
        let cold_frame = preview_frame(&app, win, &headless);
        assert_eq!(hot_frame, cold_frame);
        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                let cold = view.flow_layout().unwrap();
                assert_eq!(hot.height, cold.height);
                let width = cold.width;
                drop((hot, cold, original));
                let walks = MATH_WALKS.get();
                let blob_ref_builds = view.audio.ref_table_build_count();
                let page = view.page_mut().unwrap();
                page.stop_capturing().unwrap();
                let commit = page.insert_text("p4095", "prop:text", 0, "a", 7).unwrap();
                view.did_edit(commit, Some("p4095"), w, cx);
                let edited = view.ensure_layout(width, w).unwrap();
                assert_eq!(edited.stats.laid_out, 1);
                assert_eq!(MATH_WALKS.get(), walks);
                assert_eq!(view.audio.ref_table_build_count(), blob_ref_builds);
            })
            .unwrap()
        });
    }

    #[test]
    fn page_folds_limit_surface_preview_media_and_math_until_link_reveal() {
        for (collapsed, separate_note, reveal) in [
            (false, false, false),
            (true, true, false),
            (true, false, false),
            (true, false, true),
        ] {
            let platform = ui::HeadlessPlatform::new(900, 700, 1.0);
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
            let headless = platform.windows().into_iter().next().unwrap();
            let mut state = surface_ref_page(0);
            let board = state.workspace.page_mut("board").unwrap();
            add_preview_image(board, "fold-image");
            board
                .add_block(
                    "math",
                    BlockSpec::Latex {
                        latex: "c+d".into(),
                    },
                    Some("note"),
                    None,
                    12,
                )
                .unwrap();
            let host = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            if separate_note {
                host.delete_block_subtree("note", "ref", 10).unwrap();
                host.add_block(
                    "second",
                    BlockSpec::Note { xywh: None },
                    Some("root"),
                    None,
                    11,
                )
                .unwrap();
                host.add_block(
                    "ref",
                    BlockSpec::SurfaceRef {
                        reference: "frame-b".into(),
                        ref_flavour: "affine:frame".into(),
                        caption: String::new(),
                    },
                    Some("second"),
                    None,
                    12,
                )
                .unwrap();
            }
            host.add_block(
                "heading",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::H1,
                    text: "Section".into(),
                },
                Some("note"),
                Some(0),
                13,
            )
            .unwrap();
            host.set_block_prop(
                "heading",
                "prop:collapsed",
                y_octo::SessionValue::Any(if collapsed { Any::True } else { Any::False }),
                14,
            )
            .unwrap();
            app.update(|cx| {
                win.update(cx, |view, _, cx| view.set_document(state, cx))
                    .unwrap()
            });
            let check = |visible| {
                headless.request_frame();
                app.update(|cx| {
                    win.update(cx, |view, _, _| {
                        assert_eq!(view.flow_layout().unwrap().block("ref").is_some(), visible);
                        assert_eq!(view.references_image_source("fold-image"), visible);
                        let snapshot = view.snapshot.clone().unwrap();
                        assert_eq!(view.snapshot_has_math_cached(&snapshot), visible);
                    })
                    .unwrap()
                });
            };
            check(!collapsed || separate_note);
            if reveal {
                app.update(|cx| {
                    win.update(cx, |view, _, cx| view.reveal_linked_block("ref".into(), cx))
                        .unwrap()
                });
                platform.run_until_parked();
                check(true);
            }
        }
    }

    fn add_formula(page: &mut PageDocSession, id: &str, now: u64) -> Option<Commit> {
        let latex = TextAttributes::from([("latex".to_string(), Any::String("x^2".into()))]);
        page.format_text(id, "prop:text", 0, 1, latex, now).unwrap()
    }

    #[test]
    fn text_edits_carry_the_math_memo_and_other_edits_walk_the_page() {
        let _preview_lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        type TextEdit = fn(&mut PageDocSession, u64) -> Option<Commit>;
        type ViewEdit = fn(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>);
        enum Step {
            Text(&'static str, TextEdit),
            View(ViewEdit),
        }
        let rows: [(&str, Step, usize, bool); 10] = [
            (
                "keystroke in a page without math",
                Step::Text("p5000", |p, t| {
                    p.insert_text("p5000", "prop:text", 0, "a", t).unwrap()
                }),
                0,
                false,
            ),
            (
                "formula added",
                Step::Text("m1", |p, t| add_formula(p, "m1", t)),
                0,
                true,
            ),
            (
                "second formula added",
                Step::Text("m2", |p, t| add_formula(p, "m2", t)),
                0,
                true,
            ),
            (
                "keystroke beside formulas",
                Step::Text("p1", |p, t| {
                    p.insert_text("p1", "prop:text", 0, "a", t).unwrap()
                }),
                0,
                true,
            ),
            (
                "keystroke in a block that keeps its formula",
                Step::Text("m1", |p, t| {
                    p.insert_text("m1", "prop:text", 2, "a", t).unwrap()
                }),
                0,
                true,
            ),
            (
                "a formula removed while another stays",
                Step::Text("m1", |p, t| {
                    p.remove_text("m1", "prop:text", 0, 1, t).unwrap()
                }),
                1,
                true,
            ),
            (
                "the last formula removed",
                Step::Text("m2", |p, t| {
                    p.remove_text("m2", "prop:text", 0, 1, t).unwrap()
                }),
                1,
                false,
            ),
            (
                "undo",
                Step::View(|v, w, cx| v.history(false, w, cx).unwrap()),
                1,
                true,
            ),
            (
                "redo",
                Step::View(|v, w, cx| v.history(true, w, cx).unwrap()),
                1,
                false,
            ),
            (
                "full document refresh",
                Step::View(|v, _, _| v.refresh_document()),
                1,
                false,
            ),
        ];

        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                crate::block_flow::bump_preview_revision();
                view.set_document(plain_page(PARAGRAPHS), cx);
                let snapshot = view.snapshot.clone().unwrap();
                assert!(!view.snapshot_has_math_cached(&snapshot));
                for (now, (name, step, walks, has_math)) in (1_000..).step_by(1_000).zip(rows) {
                    match step {
                        Step::Text(id, edit) => {
                            let page = view.page_mut().unwrap();
                            page.stop_capturing().unwrap();
                            let commit = edit(page, now);
                            page.stop_capturing().unwrap();
                            assert!(commit.is_some(), "{name}: the edit writes");
                            view.did_edit(commit, Some(id), w, cx);
                        }
                        Step::View(edit) => edit(view, w, cx),
                    }
                    let snapshot = view.snapshot.clone().unwrap();
                    let before = MATH_WALKS.get();
                    assert_eq!(view.snapshot_has_math_cached(&snapshot), has_math, "{name}");
                    assert_eq!(MATH_WALKS.get() - before, walks, "{name}: page walks");
                    assert_eq!(
                        crate::block_flow::snapshot_has_math(&snapshot),
                        has_math,
                        "{name}: the memo matches a walk"
                    );
                    let preview_rev = crate::block_flow::document_preview_revision(
                        has_math,
                        None,
                        &BTreeSet::new(),
                    );
                    assert_eq!(preview_rev != 0, has_math, "{name}: preview revision");
                }
            })
            .unwrap()
        });
    }

    #[test]
    fn keystroke_replaces_its_body_in_place_unless_another_holder_keeps_the_layout() {
        fn keystroke(
            view: &mut PlaygroundView,
            w: &mut Window,
            cx: &mut Context<PlaygroundView>,
            now: u64,
        ) {
            let page = view.page_mut().unwrap();
            page.stop_capturing().unwrap();
            let commit = page.insert_text("p100", "prop:text", 0, "a", now).unwrap();
            view.did_edit(commit, Some("p100"), w, cx);
        }
        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_document(plain_page(200), cx);
                let first = view.ensure_layout(800.0, w).unwrap();
                let blocks = first.blocks.len();
                let mut buffer = first.blocks.as_ptr();
                drop(first);
                for (now, hold) in [(1_000, false), (2_000, true), (3_000, false)] {
                    let held = hold.then(|| view.ensure_layout(800.0, w).unwrap());
                    keystroke(view, w, cx, now);
                    let layout = view.ensure_layout(800.0, w).unwrap();
                    assert_eq!(
                        (layout.stats.laid_out, layout.stats.reused),
                        (1, blocks - 1),
                        "hold {hold}"
                    );
                    let text = &layout.block("p100").unwrap().body.plain;
                    assert!(text.starts_with('a'), "hold {hold}: {text}");
                    match held {
                        None => assert_eq!(layout.blocks.as_ptr(), buffer, "replaced in place"),
                        Some(held) => {
                            assert!(!Rc::ptr_eq(&held, &layout));
                            assert_ne!(layout.blocks.as_ptr(), held.blocks.as_ptr());
                            let old = &held.block("p100").unwrap().body.plain;
                            assert_eq!(old.len() + 1, text.len(), "the held layout keeps its text");
                        }
                    }
                    buffer = layout.blocks.as_ptr();
                }
            })
            .unwrap()
        });
    }

    #[test]
    fn preedit_snapshot_cache_hits_invalidates_and_clears_on_inline_or_end() {
        use std::borrow::Cow;
        use ui::EntityInputHandler as _;

        let mut state = DocState::new("preedit-cache", 33).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Cache", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Cache".into(),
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
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "hello world".into(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "t1",
            BlockSpec::Table {
                rows: vec![vec!["cell".into()]],
            },
            Some("note"),
            None,
            4,
        )
        .unwrap();

        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_document(state, cx);
                view.editor.selection = Some(crate::editor_session::DocumentSelection::caret(
                    crate::editor_session::DocPoint::new("p1", 5),
                ));

                // Non-composing display_text() borrows with zero allocation.
                let borrowed = view.display_text().expect("non-composing display_text");
                assert!(matches!(borrowed, Cow::Borrowed("hello world")));
                assert!(view.preedit_snapshot_rc().is_none());
                assert!(view.preedit_snapshot_cache.borrow().is_none());

                // 1) Active body preedit caches Arc<PageSnapshot> across repeated calls.
                view.replace_and_mark_text_in_range(None, "你好", None, w, cx);
                let owned = view.display_text().expect("composing display_text");
                assert!(matches!(owned, Cow::Owned(_)));
                assert_eq!(owned.as_ref(), "hello你好 world");

                let first = view.preedit_snapshot_rc().expect("cached preedit");
                let second = view.preedit_snapshot_rc().expect("cached preedit hit");
                assert!(
                    std::sync::Arc::ptr_eq(&first, &second),
                    "same preedit must hit cache"
                );

                // 2a) Changing preedit text invalidates cache.
                view.replace_and_mark_text_in_range(None, "你好世界", None, w, cx);
                let after_text = view.preedit_snapshot_rc().expect("rebuilt after text");
                assert!(!std::sync::Arc::ptr_eq(&first, &after_text));
                assert_eq!(
                    crate::editor_session::text_content(after_text.block("p1").unwrap()),
                    Some("hello你好世界 world")
                );

                // 2b) Changing replacement (start, end) invalidates even with same text.
                let new_rep = crate::editor_session::DocumentSelection::caret(
                    crate::editor_session::DocPoint::new("p1", 0),
                )
                .snapshot(view.page().unwrap())
                .unwrap();
                view.editor.preedit.as_mut().unwrap().replacement = new_rep;
                let after_anchor = view.preedit_snapshot_rc().expect("rebuilt after anchor");
                assert!(!std::sync::Arc::ptr_eq(&after_text, &after_anchor));
                assert_eq!(
                    crate::editor_session::text_content(after_anchor.block("p1").unwrap()),
                    Some("你好世界hello world")
                );

                // 2c) Bumping doc_rev invalidates cache.
                view.doc_rev += 1;
                let after_doc_rev = view.preedit_snapshot_rc().expect("rebuilt after doc_rev");
                assert!(!std::sync::Arc::ptr_eq(&after_anchor, &after_doc_rev));

                // 2d) Remote/local mutation bumping page_rev invalidates cache.
                view.page_mut()
                    .unwrap()
                    .insert_text("p1", "prop:text", 11, "!", 100)
                    .unwrap();
                let after_page_rev = view.preedit_snapshot_rc().expect("rebuilt after page_rev");
                assert!(!std::sync::Arc::ptr_eq(&after_doc_rev, &after_page_rev));

                // 2e) Switching active_content_scope invalidates cache.
                view.mode = PlaygroundMode::Edgeless;
                view.edgeless_readonly_selection_target = Some(("note".into(), true));
                let after_scope = view.preedit_snapshot_rc().expect("rebuilt after scope");
                assert!(!std::sync::Arc::ptr_eq(&after_page_rev, &after_scope));
                view.mode = PlaygroundMode::Page;
                view.edgeless_readonly_selection_target = None;

                // 3a) Inline table preedit clears cache immediately and never serves stale body cache.
                let (row_id, col_id) =
                    match &view.snapshot.as_ref().unwrap().block("t1").unwrap().content {
                        BlockContent::Table(t) => t.cells.keys().next().cloned().unwrap(),
                        _ => panic!("expected table"),
                    };
                let mut cell = crate::overlays::InlineTableCell::new(
                    "t1".into(),
                    row_id.clone(),
                    col_id.clone(),
                    "cell".into(),
                );
                cell.input.select(0..0);
                cell.input.mark(None, "表", None);
                view.table_cell = Some(cell);
                assert!(view.has_inline_preedit());
                let inline_snap = view.preedit_snapshot_rc().expect("inline preedit snapshot");
                assert!(
                    view.preedit_snapshot_cache.borrow().is_none(),
                    "inline preedit must clear body snapshot cache"
                );
                assert!(!std::sync::Arc::ptr_eq(&after_scope, &inline_snap));
                let cell_text = match &inline_snap.block("t1").unwrap().content {
                    BlockContent::Table(t) => t
                        .cells
                        .get(&(row_id, col_id))
                        .map(|c| c.text.plain.as_str()),
                    _ => None,
                };
                assert_eq!(cell_text, Some("表cell"));
                view.table_cell = None;

                // 3b) Ending composition releases the cache immediately.
                let _ = view.preedit_snapshot_rc().expect("re-populated body cache");
                assert!(view.preedit_snapshot_cache.borrow().is_some());
                view.clear_composition(w, cx);
                assert!(view.preedit_snapshot_cache.borrow().is_none());
                assert!(view.preedit_snapshot_rc().is_none());
            })
            .unwrap();
        });
    }

    #[test]
    fn refresh_document_directory_sync_handles_mode_page_switch_dirty_and_duplicate_ids() {
        use blocksuite_editor::WorkspaceDocDirectory as _;
        let mut state = DocState::new("dir-sync", 31).unwrap();
        for (id, title) in [("page-a", "Alpha"), ("page-b", "Beta"), ("page-c", "Gamma")] {
            state.workspace.create_page(id, title, 100).unwrap();
            let page = state.workspace.ensure_page(id).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: title.into(),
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
                "p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("body {id}"),
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
        }

        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, _w, cx| {
                view.set_document(state, cx);
                let id_a = directory::EditorDocId::new("page-a");
                let id_b = directory::EditorDocId::new("page-b");
                assert_eq!(view.page_id.as_deref(), Some("page-a"));
                assert!(view.default_doc_directory.doc_snapshot(&id_a).is_none());
                assert!(view.default_doc_directory.doc_snapshot(&id_b).is_some());

                // P0-2: Switching active page without editing must republish the prior active page.
                view.page_id = Some("page-b".into());
                view.refresh_document();
                assert!(view.default_doc_directory.doc_snapshot(&id_a).is_some());
                assert!(view.default_doc_directory.doc_snapshot(&id_b).is_none());

                view.page_id = Some("page-a".into());
                view.refresh_document();
                assert!(view.default_doc_directory.doc_snapshot(&id_a).is_none());
                assert!(view.default_doc_directory.doc_snapshot(&id_b).is_some());

                // P0-1: Mode switch updates last_mode and triggers directory upsert.
                view.mode = PlaygroundMode::Edgeless;
                view.refresh_document();
                assert_eq!(view.page_dir_sync.last_mode, Some(PlaygroundMode::Edgeless));

                // P0-3: doc_directory_mut() marks page_dir_sync dirty so external mutations resync.
                let _ = view.doc_directory_mut();
                assert!(view.page_dir_sync.dirty);
                view.default_doc_directory.clear_doc_snapshot("page-b");
                view.refresh_document();
                assert!(!view.page_dir_sync.dirty);
                assert!(view.default_doc_directory.doc_snapshot(&id_b).is_some());

                // P0-4: Duplicate page.id + deleted page with equal total length must not fool fast path.
                let env_before = view.env_rev;
                let pages_target =
                    y_octo::TypeTarget::Path(y_octo::TypePath::root("meta").key("pages"));
                let root = view.state.workspace.root_mut();
                root.array_remove(&pages_target, 2, 1).unwrap();
                root.array_push(
                    &pages_target,
                    vec![y_octo::SessionValue::Map(vec![
                        (
                            "id".to_string(),
                            y_octo::SessionValue::Any(Any::String("page-a".into())),
                        ),
                        (
                            "title".to_string(),
                            y_octo::SessionValue::Any(Any::String("Alpha".into())),
                        ),
                        (
                            "createDate".to_string(),
                            y_octo::SessionValue::Any(Any::Float64(100.0.into())),
                        ),
                    ])],
                )
                .unwrap();
                view.refresh_document();
                assert!(view.env_rev > env_before);
                assert_eq!(view.page_titles.len(), 2);
                assert!(!view.page_titles.contains_key("page-c"));
                assert!(!view.page_dir_sync.entries.contains_key("page-c"));
            })
            .unwrap();
        });
    }

    #[test]
    fn layout_environment_and_cache_invalidate_on_font_registration_and_scale_factor_change() {
        use std::borrow::Cow;

        let mut state = DocState::new("font-dpr-cache", 41).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Fonts", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Fonts".into(),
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
        for id in ["p1", "p2"] {
            page.add_block(
                id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Sample text for {id}"),
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
        }

        let base_env = LayoutEnvironment {
            width_bits: 640.0_f32.to_bits(),
            theme: PlaygroundTheme::Light,
            typography: crate::block_flow::EditorTypography::default(),
            env_rev: 1,
            preview_rev: 0,
            is_rtl: false,
            form_factor: FormFactor::Desktop,
            phone_calendar_can_add: false,
            default_code_line_numbers: None,
            utc_offset_minutes: 0,
            local_day: 0,
            font_cache_key: (1, 0),
            scale_factor_bits: 1.0_f32.to_bits(),
            narrow_viewport: false,
        };
        let env_cases = [
            (
                "font_generation",
                LayoutEnvironment {
                    font_cache_key: (1, 1),
                    ..base_env.clone()
                },
            ),
            (
                "text_system_id",
                LayoutEnvironment {
                    font_cache_key: (2, 0),
                    ..base_env.clone()
                },
            ),
            (
                "scale_factor_2x",
                LayoutEnvironment {
                    scale_factor_bits: 2.0_f32.to_bits(),
                    ..base_env.clone()
                },
            ),
            (
                "narrow_viewport",
                LayoutEnvironment {
                    narrow_viewport: true,
                    ..base_env.clone()
                },
            ),
        ];
        for (label, changed) in env_cases {
            assert!(
                base_env != changed,
                "{label}: LayoutEnvironment must differ"
            );
        }

        let app_1x = ui::Application::with_platform(ui::HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| {
                cx.text_system()
                    .add_fonts(vec![Cow::Borrowed(
                        blocksuite_editor::theme::bundled_font_bytes()[1],
                    )])
                    .unwrap();
            });
        let win_1x = app_1x
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        let app_2x = ui::Application::with_platform(ui::HeadlessPlatform::new(1280, 800, 2.0))
            .run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
        let win_2x = app_2x
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ui::EmptyView)
                })
            })
            .unwrap();

        app_1x.update(|cx1| {
            win_1x
                .update(cx1, |view, w1, cx1| {
                    view.set_document(state, cx1);
                    let first = view.ensure_layout(640.0, w1).expect("initial layout");
                    assert_eq!(first.stats.laid_out, 3);
                    assert_eq!(first.stats.reused, 0);
                    let key1 = view.layout.as_ref().expect("cached key").0.clone();

                    let hit = view.ensure_layout(640.0, w1).expect("cache hit");
                    assert!(Rc::ptr_eq(&first, &hit));

                    // Registering a new font without changing doc_rev or env_rev must bypass the
                    // outer LayoutKey and clear dirty_text (same_environment == false) for full relayout.
                    view.dirty_text
                        .get_or_insert_with(BTreeSet::new)
                        .insert("p1".into());
                    cx1.text_system()
                        .add_fonts(vec![Cow::Borrowed(
                            blocksuite_editor::theme::bundled_font_bytes()[0],
                        )])
                        .unwrap();
                    let after_font = view.ensure_layout(640.0, w1).expect("relayout after font");
                    assert!(!Rc::ptr_eq(&first, &after_font));
                    assert_eq!(after_font.stats.laid_out, 3);
                    assert_eq!(after_font.stats.reused, 0);
                    let key_after_font = view.layout.as_ref().expect("font key").0.clone();
                    assert_eq!(key_after_font.doc_rev, key1.doc_rev);
                    assert_eq!(key_after_font.environment.env_rev, key1.environment.env_rev);
                    assert_ne!(
                        key_after_font.environment.font_cache_key,
                        key1.environment.font_cache_key
                    );

                    // Moving to a 2.0x DPR window with identical doc_rev and env_rev must also
                    // invalidate LayoutEnvironment and trigger full relayout.
                    view.dirty_text
                        .get_or_insert_with(BTreeSet::new)
                        .insert("p1".into());
                    let after_dpr = app_2x.update(|cx2| {
                        win_2x
                            .update(cx2, |_, w2, _| {
                                view.ensure_layout(640.0, w2).expect("relayout after dpr")
                            })
                            .unwrap()
                    });
                    assert!(!Rc::ptr_eq(&after_font, &after_dpr));
                    assert_eq!(after_dpr.stats.laid_out, 3);
                    assert_eq!(after_dpr.stats.reused, 0);
                    let key_after_dpr = view.layout.as_ref().expect("dpr key").0.clone();
                    assert_eq!(key_after_dpr.doc_rev, key_after_font.doc_rev);
                    assert_eq!(
                        key_after_dpr.environment.env_rev,
                        key_after_font.environment.env_rev
                    );
                    assert_eq!(
                        key_after_dpr.environment.scale_factor_bits,
                        2.0_f32.to_bits()
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn blob_rev_and_pdf_fast_paths_handle_cold_open_deletions_and_surface_ref_projection() {
        let mut state = plain_page(1);
        state.workspace.create_page("board", "board", 1).unwrap();
        let board = state.workspace.ensure_page("board").unwrap();
        board
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "board".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        board
            .add_block(
                "note",
                BlockSpec::Note {
                    xywh: Some("[10,10,500,500]".into()),
                },
                Some("root"),
                None,
                2,
            )
            .unwrap();
        board
            .add_block("surface", BlockSpec::Surface, Some("root"), None, 3)
            .unwrap();
        board
            .add_block(
                "frame-b",
                BlockSpec::Frame {
                    title: "Board".into(),
                    xywh: Some("[0,0,600,550]".into()),
                    presentation_index: None,
                },
                Some("surface"),
                None,
                4,
            )
            .unwrap();
        add_preview_image(board, "board-image");

        let app = ui::Application::with_platform(ui::HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, _w, cx| {
                view.set_document(state, cx);
                // Cold open must mark has_snapshot_root = true so unknown blobs do not default to by_image.
                assert!(!view.audio.blob_ref_kinds_for("unknown").by_image);
                let builds0 = view.audio.ref_table_build_count();
                let pdf0 = PlaygroundView::active_pdf_scan_count();

                // Plain structural split skips blob ref table rebuild and PDF scan.
                view.state
                    .workspace
                    .page_mut(HOME_PAGE_ID)
                    .unwrap()
                    .split_text_block(
                        "p0",
                        "p1",
                        1,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "".into(),
                        },
                        5,
                    )
                    .unwrap();
                view.refresh_document();
                assert_eq!(view.audio.ref_table_build_count(), builds0);
                assert_eq!(PlaygroundView::active_pdf_scan_count(), pdf0);

                // Add an image, then delete it (1 -> 0): must rebuild and clear old reference.
                view.state
                    .workspace
                    .page_mut(HOME_PAGE_ID)
                    .unwrap()
                    .add_block(
                        "img1",
                        BlockSpec::Image {
                            source_id: "blob-img-1".into(),
                            caption: "".into(),
                            width: 100.0,
                            height: 100.0,
                            xywh: None,
                        },
                        Some("note"),
                        None,
                        6,
                    )
                    .unwrap();
                view.refresh_document();
                let builds_after_add = view.audio.ref_table_build_count();
                assert_eq!(builds_after_add, builds0 + 1);
                assert!(
                    view.audio
                        .referenced_media_sources()
                        .any(|(s, _)| s == "blob-img-1")
                );

                // Editing a plain paragraph while 1 image exists still skips blob rebuild.
                view.state
                    .workspace
                    .page_mut(HOME_PAGE_ID)
                    .unwrap()
                    .split_text_block(
                        "p1",
                        "p2",
                        1,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "".into(),
                        },
                        7,
                    )
                    .unwrap();
                view.refresh_document();
                assert_eq!(view.audio.ref_table_build_count(), builds_after_add);

                // Deleting the last image (1 -> 0) must rebuild and clear blob-img-1.
                view.state
                    .workspace
                    .page_mut(HOME_PAGE_ID)
                    .unwrap()
                    .delete_block_subtree("note", "img1", 8)
                    .unwrap();
                view.refresh_document();
                let builds_after_del = view.audio.ref_table_build_count();
                assert_eq!(builds_after_del, builds_after_add + 1);
                assert_eq!(view.audio.referenced_media_sources().count(), 0);

                // Add a SurfaceRef projecting an external note image, then delete the SurfaceRef
                // (preview_host_blocks 1 -> 0 with blob_rev unchanged): must clear projected image.
                view.state
                    .workspace
                    .page_mut(HOME_PAGE_ID)
                    .unwrap()
                    .add_block(
                        "sref1",
                        BlockSpec::SurfaceRef {
                            reference: "frame-b".into(),
                            ref_flavour: "affine:frame".into(),
                            caption: "".into(),
                        },
                        Some("note"),
                        None,
                        9,
                    )
                    .unwrap();
                view.refresh_document();
                let builds_with_sref = view.audio.ref_table_build_count();
                assert_eq!(builds_with_sref, builds_after_del + 1);
                assert!(view.last_blob_ref_key.is_none());
                assert!(
                    view.audio
                        .referenced_media_sources()
                        .any(|(s, _)| s == "board-image")
                );

                view.state
                    .workspace
                    .page_mut(HOME_PAGE_ID)
                    .unwrap()
                    .delete_block_subtree("note", "sref1", 10)
                    .unwrap();
                view.refresh_document();
                assert_eq!(view.audio.ref_table_build_count(), builds_with_sref + 1);
                assert!(view.last_blob_ref_key.is_some());
                assert!(
                    !view
                        .audio
                        .referenced_media_sources()
                        .any(|(s, _)| s == "board-image")
                );
            })
            .unwrap();
        });
    }
}
