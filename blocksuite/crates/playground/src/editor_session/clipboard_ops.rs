use std::sync::Arc;

use blocksuite_editor::i18n;
use blocksuite_playground_doc::{
    DocError, DocResult,
    read::BlockNode,
    session::{
        delta_plain_and_utf16_len, normalize_single_line_text, sanitize_single_line_delta,
        split_delta,
    },
};
use y_octo::TextDeltaOp;

use super::*;
use crate::clipboard::{
    MAX_CLIPBOARD_BLOB_BYTES, MAX_CLIPBOARD_TOTAL_BLOB_BYTES, Slice, SliceBlobs,
};

enum PasteMedia {
    Slice { blobs: SliceBlobs, skipped: usize },
    Image { source: String, bytes: Arc<Vec<u8>> },
}

enum PasteTarget {
    TextSelection,
    /// `Enter` on a text selection across blocks: like [`Self::TextSelection`], but a range that
    /// starts in code splits there too, instead of taking the pasted line break as code text.
    EnterAcrossBlocks,
    BlockSelection {
        first_parent_id: String,
        first_slot: usize,
        first_id: String,
        first_editable: bool,
        first_len: u64,
        extra_deletes: Vec<(String, String)>,
    },
}

impl PlaygroundView {
    pub(crate) fn clipboard_slice(&self) -> Option<crate::clipboard::Slice> {
        let sel = self.editor.selection.as_ref()?;
        if sel.empty() {
            return None;
        }
        let snapshot = self.page_snapshot()?;
        let page = self.page()?;
        let scope = self.active_content_scope();
        let (start, end, range, _) = sel.in_document(snapshot, &scope)?;
        let mut ids: BTreeSet<_> = range.intermediate.iter().map(String::as_str).collect();
        ids.extend([start.block_id.as_str(), end.block_id.as_str()]);
        let root = snapshot.root.as_ref()?;
        let scope_roots = scope.content_roots(root);
        let mut selected = BTreeMap::new();
        let content =
            std::iter::once(root).chain(scope_roots.iter().copied().flat_map(BlockNode::walk));
        for node in content.filter(|n| ids.contains(n.id.as_str())) {
            let delta = if text_content(node).is_some() {
                let (rich, _) = page.read_editable_text(&node.id).ok()?;
                let from = if node.id == start.block_id {
                    start.offset()
                } else {
                    0
                };
                let (_, tail) = split_delta(&rich.delta, from).ok()?;
                if node.id == end.block_id {
                    split_delta(&tail, end.offset() - from).ok()?.0
                } else {
                    tail
                }
            } else {
                Vec::new()
            };
            selected.insert(
                node.id.clone(),
                crate::clipboard::SliceBlock::from_node(
                    node,
                    page.export_slice_props(&node.id).ok()?,
                    &delta,
                ),
            );
        }
        let mut blocks: Vec<_> = selected.remove(&root.id).into_iter().collect();
        for child in scope_roots {
            crate::clipboard::SliceBlock::keep_selected(child, &mut selected, &mut blocks);
        }
        Some(crate::clipboard::Slice::new(
            self.state.workspace.room(),
            self.page_id.as_deref()?,
            blocks,
        ))
    }

    pub(super) fn current_flow_layout(&mut self, w: &Window) -> Option<Rc<FlowLayout>> {
        if self.mode == crate::PlaygroundMode::Page {
            let width = self
                .current_page_geometry(f32::from(self.canvas_rect(w).1.width))
                .column_width;
            self.ensure_layout(width, w)
        } else {
            self.flow_layout()
        }
    }

    pub(crate) fn write_clipboard_slice(&mut self, slice: &Slice, cx: &mut Context<Self>) -> usize {
        let dir = self.doc_directory();
        let skipped = crate::clipboard::write_slice_with_blobs_and_mentions(
            slice,
            |id| self.state.blobs.get(id).map(|blob| blob.as_slice()),
            &|user_id| dir.resolve_mention_user(user_id),
            self.locale,
            cx,
        );
        if skipped > 0 {
            let message = i18n::editor_clipboard_copied_skipped(self.locale, skipped as u64);
            self.show_timed_context_toast(&message, cx);
        }
        skipped
    }

    fn clipboard_image_slice(&self, item: &ui::ClipboardItem) -> Option<(Slice, PasteMedia)> {
        if self.mode != crate::PlaygroundMode::Page || self.page_readonly {
            return None;
        }
        let page_id = self.page_id.as_deref()?;
        use crate::block_flow::{ImageHeaderProbe, probe_image_header_status};

        let (bytes, size) = item.entries().iter().find_map(|entry| {
            let ui::ClipboardEntry::Image(image) = entry else {
                return None;
            };
            if image.bytes.len() > MAX_CLIPBOARD_BLOB_BYTES {
                return None;
            }
            let size = match probe_image_header_status(&image.bytes) {
                ImageHeaderProbe::Header(header) => {
                    Some(crate::image_cache::imported_image_size(header))
                }
                ImageHeaderProbe::OverBudget(_) => None,
                ImageHeaderProbe::Invalid => return None,
            };
            Some((&image.bytes, size))
        })?;
        let source = crate::overlays::sha256_base64url(bytes);
        let mut props = BTreeMap::from([
            ("sourceId".into(), serde_json::json!(source)),
            ("size".into(), serde_json::json!(bytes.len())),
        ]);
        if let Some((w, h)) = size {
            props.insert("width".into(), serde_json::json!(w));
            props.insert("height".into(), serde_json::json!(h));
        }
        let slice = crate::clipboard::Slice::new(
            self.state.workspace.room(),
            page_id,
            vec![crate::clipboard::SliceBlock {
                kind: "block".into(),
                id: String::new(),
                flavour: "affine:image".into(),
                version: Some(1),
                props,
                children: Vec::new(),
            }],
        );
        Some((
            slice,
            PasteMedia::Image {
                source,
                bytes: Arc::new(bytes.clone()),
            },
        ))
    }

    fn store_clipboard_blob(
        &mut self,
        source: String,
        bytes: Arc<Vec<u8>>,
        is_image: bool,
        cx: &Context<Self>,
    ) {
        if self.state.blobs.contains_key(&source) {
            return;
        }
        self.state.blobs.insert(source.clone(), bytes.clone());
        if is_image {
            self.images.decode_into_slot(source.clone(), &bytes);
        }
        self.queue_blob_upload(source, bytes, cx);
        self.env_rev += 1;
    }

    pub(crate) fn store_clipboard_slice_blobs(
        &mut self,
        slice: &Slice,
        mut blobs: SliceBlobs,
        cx: &Context<Self>,
    ) -> usize {
        let mut stored_total = 0usize;
        let mut size_skipped = 0usize;
        for (source, block) in slice.media_blocks() {
            if self.state.blobs.contains_key(source) {
                continue;
            }
            let Some(bytes) = blobs.remove(source) else {
                continue;
            };
            if bytes.len() > MAX_CLIPBOARD_BLOB_BYTES
                || stored_total
                    .checked_add(bytes.len())
                    .is_none_or(|next| next > MAX_CLIPBOARD_TOTAL_BLOB_BYTES)
            {
                size_skipped += 1;
                continue;
            }
            if bytes.is_empty() {
                continue;
            }
            let padded_key = crate::overlays::sha256_base64url(&bytes);
            if padded_key != source && padded_key.strip_suffix('=') != Some(source) {
                continue;
            }
            let is_image = block.flavour == "affine:image";
            if is_image
                && matches!(
                    crate::block_flow::probe_image_header_status(&bytes),
                    crate::block_flow::ImageHeaderProbe::Invalid
                )
            {
                continue;
            }
            stored_total += bytes.len();
            self.store_clipboard_blob(source.to_owned(), Arc::new(bytes), is_image, cx);
        }
        size_skipped
    }

    pub(crate) fn apply_clipboard_slice_blobs(
        &mut self,
        slice: &Slice,
        blobs: SliceBlobs,
        skipped: usize,
        cx: &mut Context<Self>,
    ) {
        let extra_skipped = if blobs.is_empty() {
            0
        } else {
            self.store_clipboard_slice_blobs(slice, blobs, cx)
        };
        let total_skipped = skipped + extra_skipped;
        if total_skipped > 0 {
            let message = i18n::editor_clipboard_pasted_skipped(self.locale, total_skipped as u64);
            self.show_timed_context_toast(&message, cx);
        }
    }

    pub(crate) fn paste_into_block_selection(
        &mut self,
        item: &ui::ClipboardItem,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let Some((slice, rich, media)) = self
            .clipboard_image_slice(item)
            .map(|(slice, media)| (slice, true, media))
            .or_else(|| {
                crate::clipboard::read_slice_with_blobs_within(
                    item,
                    MAX_CLIPBOARD_BLOB_BYTES,
                    MAX_CLIPBOARD_TOTAL_BLOB_BYTES,
                )
                .map(|(slice, rich, blobs, skipped)| {
                    (slice, rich, PasteMedia::Slice { blobs, skipped })
                })
            })
        else {
            return Ok(());
        };
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(());
        };
        let Some(root) = snapshot.root.as_ref() else {
            return Ok(());
        };
        let selected_set: BTreeSet<&str> = self
            .editor
            .block_selection
            .iter()
            .map(String::as_str)
            .collect();
        let scope = self.active_content_scope();
        let doc_nodes: Vec<&BlockNode> = scope
            .content_roots(root)
            .into_iter()
            .flat_map(BlockNode::walk)
            .collect();
        let Some(&first_node) = doc_nodes.iter().find(|n| {
            !matches!(
                n.content,
                BlockContent::Page { .. } | BlockContent::Note { .. }
            ) && selected_set.contains(n.id.as_str())
        }) else {
            return Ok(());
        };
        let Some((first_parent, first_slot)) = parent_of(&snapshot, &first_node.id) else {
            return Ok(());
        };
        let first_id = first_node.id.clone();
        let first_editable = text_content(first_node).is_some();
        let first_len = text_content(first_node).map_or(0, |s| s.encode_utf16().count() as u64);
        // Walk the full document tree (including blocks hidden inside collapsed headings or
        // toggles) and collect every other selected block not already covered by a subtree-deleted
        // ancestor (`!first_editable` `first_id` or any non-`first_id` selected ancestor).
        let mut extra_deletes: Vec<(String, String)> = Vec::new();
        for n in doc_nodes {
            if n.id == first_id
                || matches!(
                    n.content,
                    BlockContent::Page { .. } | BlockContent::Note { .. }
                )
                || !selected_set.contains(n.id.as_str())
            {
                continue;
            }
            let mut cur = n.id.as_str();
            let mut covered_by_deleted_ancestor = false;
            while let Some((parent, _)) = parent_of(&snapshot, cur) {
                if (parent.id == first_id && !first_editable)
                    || (parent.id != first_id && selected_set.contains(parent.id.as_str()))
                {
                    covered_by_deleted_ancestor = true;
                    break;
                }
                cur = &parent.id;
            }
            if !covered_by_deleted_ancestor && let Some((parent, _)) = parent_of(&snapshot, &n.id) {
                extra_deletes.push((parent.id.clone(), n.id.clone()));
            }
        }
        let target = PasteTarget::BlockSelection {
            first_parent_id: first_parent.id.clone(),
            first_slot,
            first_id,
            first_editable,
            first_len,
            extra_deletes,
        };
        drop(snapshot);
        self.paste_with_target(slice, rich, target, media, w, cx)
    }

    pub(super) fn paste_body_clipboard_image(
        &mut self,
        item: &ui::ClipboardItem,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<DocResult> {
        let (slice, media) = self.clipboard_image_slice(item)?;
        Some(self.paste_with_target(slice, true, PasteTarget::TextSelection, media, w, cx))
    }

    /// `Enter` on a text selection across blocks: deletes the whole selection and splits at the
    /// caret, whatever blocks the selection starts and ends in.
    pub(super) fn split_selection_across_blocks(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let slice = crate::clipboard::Slice::from_plain("\n");
        let media = PasteMedia::Slice {
            blobs: SliceBlobs::new(),
            skipped: 0,
        };
        self.paste_with_target(slice, false, PasteTarget::EnterAcrossBlocks, media, w, cx)
    }

    pub(crate) fn paste_slice(
        &mut self,
        slice: crate::clipboard::Slice,
        rich: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        self.paste_slice_with_blobs(slice, rich, SliceBlobs::new(), 0, w, cx)
    }

    pub(super) fn paste_slice_with_blobs(
        &mut self,
        slice: Slice,
        rich: bool,
        blobs: SliceBlobs,
        skipped: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        self.paste_with_target(
            slice,
            rich,
            PasteTarget::TextSelection,
            PasteMedia::Slice { blobs, skipped },
            w,
            cx,
        )
    }

    fn paste_with_target(
        &mut self,
        mut slice: crate::clipboard::Slice,
        mut rich: bool,
        target: PasteTarget,
        media: PasteMedia,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.mode == crate::PlaygroundMode::Page && self.page_readonly {
            return Ok(());
        }
        let split_code = matches!(target, PasteTarget::EnterAcrossBlocks);
        let (text_sel, start, end, single_block, first_editable, block_dest, extra_deletes) =
            match target {
                PasteTarget::TextSelection | PasteTarget::EnterAcrossBlocks => {
                    // The next layout reuses this one. The range does not depend on it.
                    self.current_flow_layout(w);
                    let (Some(sel), Some(snapshot)) =
                        (self.editor.selection.clone(), self.page_snapshot())
                    else {
                        return Ok(());
                    };
                    let (start, end, single_block) = {
                        let scope = self.active_content_scope();
                        let (s, e, ..) = sel.in_document(snapshot, &scope).ok_or_else(|| {
                            DocError::InvalidState("selection outside page content".into())
                        })?;
                        (s.clone(), e.clone(), s.block_id == e.block_id)
                    };
                    (Some(sel), start, end, single_block, true, None, Vec::new())
                }
                PasteTarget::BlockSelection {
                    first_parent_id,
                    first_slot,
                    first_id,
                    first_editable,
                    first_len,
                    extra_deletes,
                } => (
                    None,
                    DocPoint::new(&first_id, 0),
                    DocPoint::new(&first_id, first_len),
                    true,
                    first_editable,
                    Some((first_parent_id, first_slot)),
                    extra_deletes,
                ),
            };
        slice.unwrap_for_note_paste();
        if slice.content.is_empty() {
            return Ok(());
        }
        let is_block_paste = block_dest.is_some();
        let now = self.now_ms(cx) as u64;
        let from = start.offset();
        let id = start.block_id.clone();
        let snapshot = self
            .snapshot
            .clone()
            .ok_or_else(|| DocError::InvalidState("missing document".into()))?;
        let node = snapshot
            .block(&id)
            .ok_or_else(|| DocError::BlockNotFound(id.clone()))?;
        if first_editable
            && !split_code
            && matches!(node.content, BlockContent::Code { .. })
            && !matches!(media, PasteMedia::Image { .. })
        {
            if extra_deletes.is_empty()
                && let Some(sel) = text_sel
            {
                return self.replace_selection(sel, &slice.plain(), w, cx);
            }
            let plain = slice.plain();
            slice = crate::clipboard::Slice::new(
                self.state.workspace.room(),
                self.page_id.as_deref().unwrap_or(""),
                vec![crate::clipboard::SliceBlock::plain_block(&plain, 0)],
            );
            rich = false;
        }
        let title = matches!(node.content, BlockContent::Page { .. });
        let key = if title { "prop:title" } else { "prop:text" };
        let empty = !first_editable
            || (single_block
                && text_content(node)
                    .is_some_and(|s| s.encode_utf16().count() as u64 == end.offset() - from));
        let first = &slice.content[0];
        let use_existing = first_editable
            && first.editable()
            && (!rich || !empty || first.flavour == node.flavour || title);
        let discard_empty = !use_existing && empty && !title;
        let Some(dest) = super::paste_markdown::resolve_paste_dest(
            &snapshot,
            node,
            &id,
            title,
            discard_empty,
            block_dest.as_ref(),
            &mut slice,
        ) else {
            return Ok(());
        };
        if dest.is_none()
            && (slice.content.len() > 1 || !use_existing || !slice.content[0].children.is_empty())
        {
            return Err(DocError::InvalidState("no parent for pasted blocks".into()));
        }
        let scope = self.active_content_scope();
        let blocks = RangeBlocks::between_in_scope(&snapshot, &scope, &id, &end.block_id)
            .ok_or_else(|| DocError::InvalidState("selection outside page content".into()))?;
        let keep_suffix = !first_editable
            || (slice.content.len() == 1 && use_existing && slice.content[0].children.is_empty());
        let sanitized_first_delta =
            (title && use_existing).then(|| sanitize_single_line_delta(slice.content[0].delta()));
        let sanitized_first_meta = sanitized_first_delta
            .as_deref()
            .map(delta_plain_and_utf16_len);
        let next_title = title.then(|| {
            let current = text_content(node).unwrap_or("");
            let from_byte = crate::rich_text::TextBiIndex::new(current).utf16_to_utf8_clamped(from);
            let normalized_suffix;
            let suffix = if !keep_suffix {
                ""
            } else if single_block {
                let end_byte =
                    crate::rich_text::TextBiIndex::new(current).utf16_to_utf8_clamped(end.offset());
                &current[end_byte..]
            } else {
                let end_text = snapshot
                    .block(&end.block_id)
                    .and_then(text_content)
                    .unwrap_or("");
                let end_byte = crate::rich_text::TextBiIndex::new(end_text)
                    .utf16_to_utf8_clamped(end.offset());
                let raw_suffix = &end_text[end_byte..];
                if raw_suffix.contains(['\n', '\r']) {
                    normalized_suffix = normalize_single_line_text(raw_suffix);
                    normalized_suffix.as_str()
                } else {
                    raw_suffix
                }
            };
            let inserted = sanitized_first_meta
                .as_ref()
                .map_or("", |(plain, _)| plain.as_str());
            format!("{}{}{}", &current[..from_byte], inserted, suffix)
        });
        let count = slice
            .content
            .iter()
            .map(|b| b.walk().count())
            .sum::<usize>();
        let fresh: Vec<_> = (0..count).map(|_| self.fresh_block_id()).collect();
        let mut next = fresh.iter();
        let mut roots = Vec::new();
        let mut staged = Vec::with_capacity(count);
        let mut id_map = std::collections::HashMap::with_capacity(count);
        for (i, block) in slice.content.iter().enumerate() {
            let mut pending = vec![(block, None)];
            while let Some((block, parent)) = pending.pop() {
                let new_id = next
                    .next()
                    .ok_or_else(|| DocError::InvalidState("missing paste id".into()))?;
                let existing = i == 0 && parent.is_none() && use_existing;
                let target = if existing { id.clone() } else { new_id.clone() };
                if parent.is_none() {
                    roots.push(target.clone());
                }
                if !block.id.is_empty() {
                    id_map.insert(block.id.clone(), target.clone());
                }
                staged.push((block, target.clone(), parent, existing));
                pending.extend(
                    block
                        .children
                        .iter()
                        .rev()
                        .map(|b| (b, Some(target.clone()))),
                );
            }
        }
        let mut entries = Vec::with_capacity(staged.len());
        for (block, target, parent, existing) in staged {
            entries.push((
                block,
                target,
                parent,
                existing,
                block.properties_with_id_map(&id_map)?,
            ));
        }
        let last_id = roots
            .last()
            .cloned()
            .ok_or_else(|| DocError::InvalidState("empty paste".into()))?;
        let last = slice
            .content
            .last()
            .ok_or_else(|| DocError::InvalidState("empty paste".into()))?;
        let last_len = if last_id == id
            && let Some((_, len)) = sanitized_first_meta
        {
            len
        } else {
            last.plain().encode_utf16().count() as u64
        };
        let last_pos = last_len + if last_id == id { from } else { 0 };
        let pasted_container_ids = (!last.editable()).then(|| {
            entries
                .iter()
                .map(|(_, target, _, _, _)| target.clone())
                .collect::<std::collections::HashSet<_>>()
        });
        drop(snapshot);
        let (splice_base, mut splice) = (self.splice_base(), None);
        let narrow = text_sel.is_some() && single_block && !title && !keep_suffix && use_existing;
        let narrow = narrow && !discard_empty && extra_deletes.is_empty() && !(rich && empty);
        let before = match (&text_sel, self.page()) {
            (Some(sel), Some(page)) => Some(sel.snapshot(page)?),
            _ => None,
        };
        // Stop coalescing before the title check so a rejected paste never joins a later edit.
        if is_block_paste {
            self.page_mut()?.stop_capturing()?;
        }
        // The directory takes the new title only after the checks of the paste.
        let Some(commit) = self.with_title_preflight(next_title.as_deref(), |this| {
            let page = this.page_mut()?;
            let ends = (from, end.offset());
            let direct =
                match super::paste_direct::leaf_paste(narrow, &id, ends, dest.as_ref(), &entries) {
                    Some(paste) => page.paste_leaves_direct(&paste, now)?.inspect(|commit| {
                        splice = commit.as_ref().and_then(|_| {
                            super::paste_direct::insert_batch_splice_candidate(&paste)
                        });
                    }),
                    None => None,
                };
            let commit = if let Some(commit) = direct {
                commit
            } else {
                page.structural_edit(now, |page| {
                    for (parent_id, child_id) in extra_deletes.iter().rev() {
                        page.delete_block_subtree(parent_id, child_id, now)?;
                    }
                    let suffix = if !single_block {
                        if keep_suffix {
                            page.delete_cross_block_range(
                                (&id, from),
                                (&end.block_id, end.offset()),
                                &blocks.intermediate,
                                &blocks.survivors,
                                now,
                            )?;
                            Vec::new()
                        } else {
                            // Extract the raw tail of `end.block_id` before deleting the cross-block range
                            // so body soft newlines and embeds survive when moved into the new trailing block.
                            let end_delta = page.editable_text_delta(&end.block_id)?;
                            let (_, raw_suffix) = split_delta(&end_delta, end.offset())?;
                            let end_full_len = delta_plain_and_utf16_len(&end_delta).1;
                            page.delete_cross_block_range(
                                (&id, from),
                                (&end.block_id, end_full_len),
                                &blocks.intermediate,
                                &blocks.survivors,
                                now,
                            )?;
                            raw_suffix
                        }
                    } else {
                        if first_editable && end.offset() > from {
                            page.remove_text(&id, key, from, end.offset() - from, now)?;
                        }
                        if keep_suffix {
                            Vec::new()
                        } else {
                            let original_delta = page.editable_text_delta(&id)?;
                            let (_, suffix) = split_delta(&original_delta, from)?;
                            let suffix_len = delta_plain_and_utf16_len(&suffix).1;
                            if suffix_len > 0 {
                                page.remove_text(&id, key, from, suffix_len, now)?;
                            }
                            suffix
                        }
                    };
                    let mut entries = entries.into_iter().peekable();
                    if let Some((block, target, _, _, props)) =
                        entries.next_if(|(_, _, _, existing, _)| *existing)
                    {
                        if rich && empty && !title {
                            for (k, v) in props.iter().filter(|(k, _)| k != "prop:text") {
                                page.set_block_prop(&target, k, v.clone(), now)?;
                            }
                        }
                        let mut delta = vec![TextDeltaOp::Retain {
                            retain: from,
                            format: None,
                        }];
                        if let Some(delta_ops) = &sanitized_first_delta {
                            delta.extend(delta_ops.iter().cloned());
                        } else {
                            delta.extend(block.delta());
                        }
                        page.apply_text_delta(&target, key, &delta, now)?;
                    }
                    super::edit_ops::insert_paste_blocks(page, dest.as_ref(), entries, now)?;
                    if discard_empty {
                        if !first_editable && let Some((ref first_parent_id, _)) = block_dest {
                            page.delete_block_subtree(first_parent_id, &id, now)?;
                        } else {
                            page.remove_lifting_children(&id, now)?;
                        }
                    }
                    if !suffix.is_empty() {
                        let suffix = if last_id == id && title {
                            sanitize_single_line_delta(suffix)
                        } else {
                            suffix
                        };
                        if !suffix.is_empty() {
                            let mut delta = vec![TextDeltaOp::Retain {
                                retain: last_pos,
                                format: None,
                            }];
                            delta.extend(suffix);
                            page.apply_text_delta(
                                &last_id,
                                if last_id == id { key } else { "prop:text" },
                                &delta,
                                now,
                            )?;
                        }
                    }
                    Ok(())
                })?
            };
            let committed = commit.is_some();
            Ok((commit, committed))
        })?
        else {
            return Ok(());
        };
        if commit.is_some()
            && let Some(before) = before
        {
            self.page_mut()?.set_undo_selection_snapshot(before)?;
        }
        if commit.is_some() {
            match media {
                PasteMedia::Slice { blobs, skipped } => {
                    self.apply_clipboard_slice_blobs(&slice, blobs, skipped, cx);
                }
                PasteMedia::Image { source, bytes } => {
                    self.store_clipboard_blob(source, bytes, true, cx)
                }
            }
        }
        if let Some(pasted_ids) = pasted_container_ids {
            self.editor.selection = None;
            self.editor.last_typing = None;
            self.did_edit(commit, None, w, cx);
            self.select_pasted_container_caret(&pasted_ids, last_id, w, cx);
        } else {
            if is_block_paste {
                self.clear_block_selection_fields();
            }
            self.editor.selection =
                Some(DocumentSelection::caret(DocPoint::new(last_id, last_pos)));
            self.editor.last_typing = None;
            self.did_edit(commit, None, w, cx);
            self.arm_paste_splice_hint(splice_base, splice);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PlaygroundOptions, tests::open};

    #[test]
    fn batch_paste_preserves_order_marks_utf16_suffix_selection_and_history() {
        use crate::{DocState, HOME_PAGE_ID};
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

        let session = open(900, 600, PlaygroundOptions::default());
        session.frame();
        session.app.update(|cx| {
            session.window.update(cx, |view, window, cx| {
                for (count, start, end, nested) in [1, 2, 50, 500]
                    .into_iter()
                    .flat_map(|count| (0..3).map(move |at| (count, at, at, false)))
                    .chain([(5, 0, 2, true)])
                {
                    let mut state = DocState::new("paste", 22).unwrap();
                    state.workspace.create_page(HOME_PAGE_ID, "Paste", 0).unwrap();
                    let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
                    page.untracked_edit(|p| {
                        p.add_block("root", BlockSpec::Page { title: "Paste".into() }, None, None, 0)?;
                        p.add_block("note", BlockSpec::Note { xywh: None }, Some("root"), None, 0)?;
                        for n in 0..3 {
                            p.add_block(format!("p{n}"), BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: format!("L{n}😀tail"),
                            }, Some("note"), None, 0)?;
                        }
                        Ok(())
                    }).unwrap();
                    view.set_document(state, cx);
                    let selection = DocumentSelection {
                        anchor: DocPoint::new(format!("p{start}"), 2),
                        focus: DocPoint::new(format!("p{end}"), 2),
                    };
                    view.select_document_range(selection.clone(), window, cx);
                    let before = view.shared_page_snapshot().unwrap();
                    let mut html = String::new();
                    for n in 0..count {
                        html.push_str(&format!("<p><strong>😀{n}</strong></p>"));
                    }
                    let mut slice = Slice::from_html(&html).unwrap();
                    if nested {
                        slice.content[2].children.push(crate::clipboard::SliceBlock::plain_block("child", 20));
                    }
                    view.paste_slice(slice, true, window, cx).unwrap();

                    let after = view.shared_page_snapshot().unwrap();
                    let note = after.block("note").unwrap();
                    assert_eq!(note.children.len(), 3 + count - 1 - (end - start));
                    assert_eq!(before.block("note").unwrap().children.len(), 3);
                    for n in 0..count {
                        let block = &note.children[start + n];
                        let prefix = if n == 0 { format!("L{start}") } else { String::new() };
                        let suffix = if n == count - 1 { "😀tail" } else { "" };
                        let rich = view.page().unwrap().read_editable_text(&block.id).unwrap().0;
                        let text = format!("😀{n}");
                        assert_eq!(rich.plain, format!("{prefix}{text}{suffix}"));
                        assert!(rich.delta.iter().any(|op| matches!(op,
                            TextDeltaOp::Insert { insert: y_octo::TextInsert::Text(s), format: Some(attrs) }
                                if s == &text && attrs.get("bold") == Some(&y_octo::Any::True)
                        )));
                    }
                    if nested {
                        assert_eq!(text_content(&note.children[2].children[0]), Some("child"));
                    }
                    let last = &note.children[start + count - 1];
                    let offset = 2 + (count - 1).to_string().len() as u64 + if count == 1 { 2 } else { 0 };
                    let caret = DocumentSelection::caret(DocPoint::new(&last.id, offset));
                    assert_eq!(view.document_selection(), Some(&caret));
                    view.history(false, window, cx).unwrap();
                    assert_eq!(view.shared_page_snapshot().unwrap(), before);
                    assert_eq!(view.document_selection(), Some(&selection));
                    view.history(true, window, cx).unwrap();
                    assert_eq!(view.shared_page_snapshot().unwrap(), after);
                    assert_eq!(view.document_selection(), Some(&caret));
                }
            }).unwrap();
        });
    }

    #[test]
    fn batch_paste_into_title_resolves_a_dangling_child_id_and_keeps_titles_in_sync() {
        use crate::{
            DocState, HOME_PAGE_ID,
            directory::{EditorDocId, EditorDocMode, EditorDocSummary, InMemoryDocDirectory},
        };
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
        use y_octo::{Any, SessionValue, TypePath};

        let session = open(900, 600, PlaygroundOptions::default());
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    let mut state = DocState::new("paste-title", 22).unwrap();
                    state
                        .workspace
                        .create_page(HOME_PAGE_ID, "Before", 0)
                        .unwrap();
                    let collision = format!("native-{:x}-2", state.awareness.local_client_id());
                    let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
                    page.untracked_edit(|p| {
                        p.add_block(
                            "root",
                            BlockSpec::Page {
                                title: "Before".into(),
                            },
                            None,
                            None,
                            0,
                        )?;
                        p.add_block(
                            "note",
                            BlockSpec::Note { xywh: None },
                            Some("root"),
                            None,
                            0,
                        )?;
                        p.add_block(
                            "existing",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Existing".into(),
                            },
                            Some("note"),
                            None,
                            0,
                        )?;
                        p.inner_mut().array_push(
                            &TypePath::root("blocks")
                                .key("note")
                                .key("sys:children")
                                .into(),
                            vec![SessionValue::Any(Any::String(collision.clone()))],
                        )?;
                        Ok(())
                    })
                    .unwrap();
                    view.set_document(state, cx);
                    let page_id = EditorDocId::new(HOME_PAGE_ID);
                    view.set_doc_directory(Box::new(InMemoryDocDirectory::with_docs([
                        EditorDocSummary {
                            id: page_id.clone(),
                            title: "Before".into(),
                            mode: EditorDocMode::Page,
                            updated_at_ms: 0,
                        },
                    ])));
                    let assert_titles = |view: &PlaygroundView, expected: &str| {
                        assert_eq!(
                            view.page().unwrap().read_page_title().unwrap().as_deref(),
                            Some(expected)
                        );
                        assert_eq!(
                            view.doc_directory().doc_preview(&page_id).unwrap().title,
                            expected
                        );
                        let pages = view.state.workspace.list_pages().unwrap();
                        assert_eq!(
                            pages
                                .iter()
                                .find(|page| page.id == page_id.as_str())
                                .unwrap()
                                .title,
                            expected,
                        );
                        assert!(view.preflight_renamed_title.is_none());
                    };
                    assert_titles(view, "Before");
                    let selection = DocumentSelection {
                        anchor: DocPoint::new("root", 0),
                        focus: DocPoint::new("root", 6),
                    };
                    view.select_document_range(selection.clone(), window, cx);
                    let before = view.shared_page_snapshot().unwrap();
                    ui::EntityInputHandler::paste(
                        view,
                        ui::ClipboardItem::new_string("Title\nSecond\nThird".into()),
                        window,
                        cx,
                    );
                    assert_titles(view, "Title");
                    let after = view.shared_page_snapshot().unwrap();
                    let children = &after.block("note").unwrap().children;
                    assert_eq!(children[0].id, collision);
                    assert_eq!(
                        children.iter().filter_map(text_content).collect::<Vec<_>>(),
                        ["Second", "Third", "Existing"],
                    );
                    let caret = DocumentSelection::caret(DocPoint::new(&children[1].id, 5));
                    assert_eq!(view.document_selection(), Some(&caret));

                    view.history(false, window, cx).unwrap();
                    assert_titles(view, "Before");
                    assert_eq!(view.shared_page_snapshot().unwrap(), before);
                    assert_eq!(view.document_selection(), Some(&selection));
                    assert!(!view.page().unwrap().can_undo());

                    view.history(true, window, cx).unwrap();
                    assert_titles(view, "Title");
                    assert_eq!(view.shared_page_snapshot().unwrap(), after);
                    assert_eq!(view.document_selection(), Some(&caret));
                    assert!(!view.page().unwrap().can_redo());
                })
                .unwrap();
        });
    }

    // Bytes and wire data from the v0.27.5 writer.
    const LEGACY_PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2,
        0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 240, 12, 138, 6, 0,
        1, 222, 0, 247, 166, 51, 85, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    const LEGACY_PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGPwDIoGAAHeAPemM1VxAAAAAElFTkSuQmCC";
    const ATTACHMENT: &[u8] = b"notes\n";
    const ATTACHMENT_BASE64: &str = "bm90ZXMK";

    #[test]
    fn cross_workspace_media_slice_preserves_bytes_marks_order_and_single_undo() {
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
        use serde_json::{Value, json};

        let image_id = crate::overlays::sha256_base64url(LEGACY_PNG);
        assert_eq!(image_id, "f4zvwK3UgKz1vea714L2FXk6bKEEklDGLEJZ2s4z08g=");
        let attachment_id = crate::overlays::sha256_base64url(ATTACHMENT);
        let mut slice = Slice::from_html("<p><strong>Rich selection</strong></p>").unwrap();
        for (id, flavour, props) in [
            (
                "image",
                "affine:image",
                json!({"sourceId": image_id, "width": 1, "height": 1}),
            ),
            (
                "file",
                "affine:attachment",
                json!({"sourceId": attachment_id, "type": "text/plain", "name": "notes.txt", "size": 6}),
            ),
        ] {
            slice.content.push(crate::clipboard::SliceBlock {
                kind: "block".into(),
                id: id.into(),
                flavour: flavour.into(),
                version: Some(1),
                props: serde_json::from_value(props).unwrap(),
                children: Vec::new(),
            });
        }
        let assets = json!({
            (image_id.clone()): {"name": "example.png", "type": "image/png", "content": LEGACY_PNG_BASE64},
            (attachment_id.clone()): {"name": "notes.txt", "type": "text/plain", "content": ATTACHMENT_BASE64},
        });
        let envelope = json!({"snapshot": slice, "blobs": assets});
        let wrap = |envelope: &Value| {
            crate::clipboard::encode_html_snapshot(
                &json!({"BLOCKSUITE/SNAPSHOT": envelope.to_string()}).to_string(),
            )
        };
        let session = open(900, 600, PlaygroundOptions::default());
        for meta in [
            json!({"blocksuite/x-c+w": envelope.to_string()}),
            json!({"text/html": format!("<div data-blocksuite-snapshot=\"{}\"></div>", wrap(&envelope))}),
        ] {
            let mut state = crate::DocState::new("clipboard-target", 43).unwrap();
            let id = crate::HOME_PAGE_ID;
            state.workspace.create_page(id, "Target", 1).unwrap();
            let page = state.workspace.ensure_page(id).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Target".into(),
                },
                None,
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "body",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
                Some("note"),
                None,
                4,
            )
            .unwrap();
            session.view(|view, cx| view.set_document(state, cx));
            session.frame();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        assert!(view.state.blobs.is_empty());
                        view.select_document_range(
                            DocumentSelection::caret(DocPoint::new("body", 0)),
                            window,
                            cx,
                        );
                        let before = view.page().unwrap().read_page_snapshot().unwrap();
                        ui::EntityInputHandler::paste(
                            view,
                            ui::ClipboardItem::new_string_with_json_metadata(
                                "fallback".into(),
                                meta,
                            ),
                            window,
                            cx,
                        );
                        let snapshot = view.page_snapshot().unwrap();
                        let children = &snapshot.block("note").unwrap().children;
                        assert_eq!(
                            children
                                .iter()
                                .map(|block| block.flavour.as_str())
                                .collect::<Vec<_>>(),
                            [
                                "affine:paragraph",
                                "affine:image",
                                "affine:attachment",
                                "affine:paragraph"
                            ]
                        );
                        let rich = view.page().unwrap().read_editable_text("body").unwrap().0;
                        assert_eq!(rich.plain, "Rich selection");
                        assert!(
                            matches!(&rich.delta[0], TextDeltaOp::Insert { format: Some(attrs), .. }
                        if attrs.get("bold") == Some(&y_octo::Any::True))
                        );
                        assert_eq!(
                            view.state.blobs.get(&image_id).unwrap().as_slice(),
                            LEGACY_PNG
                        );
                        assert_eq!(
                            view.state.blobs.get(&attachment_id).unwrap().as_slice(),
                            ATTACHMENT
                        );
                        let ids = children
                            .iter()
                            .take(3)
                            .map(|block| block.id.clone())
                            .collect();
                        view.set_block_selection(ids, false, window, cx);
                        let copied = view.block_selection_slice().unwrap();
                        view.write_clipboard_slice(&copied, cx);
                        let item = cx.read_from_clipboard().unwrap();
                        let metadata: Value =
                            serde_json::from_str(item.metadata().unwrap()).unwrap();
                        let html = metadata["text/html"].as_str().unwrap();
                        let (_, rest) = html.split_once("data-blocksuite-snapshot=\"").unwrap();
                        let encoded = rest.split_once('"').unwrap().0;
                        let outer: Value = serde_json::from_str(
                            &crate::clipboard::decode_html_snapshot(encoded).unwrap(),
                        )
                        .unwrap();
                        let wire_html: Value =
                            serde_json::from_str(outer["BLOCKSUITE/SNAPSHOT"].as_str().unwrap())
                                .unwrap();
                        for wire in [&metadata["blocksuite/x-c+w"], &wire_html] {
                            assert_eq!(wire["snapshot"], json!(copied));
                            assert_eq!(wire["blobs"][&image_id]["type"], "image/png");
                            assert_eq!(wire["blobs"][&image_id]["content"], LEGACY_PNG_BASE64);
                            assert_eq!(wire["blobs"][&attachment_id], assets[&attachment_id]);
                        }
                        let (_, _, copied_blobs) =
                            crate::clipboard::read_slice_with_blobs(&item).unwrap();
                        assert_eq!(copied_blobs[&image_id], LEGACY_PNG);
                        assert_eq!(copied_blobs[&attachment_id], ATTACHMENT);
                        let page = view.page_mut().unwrap();
                        assert!(page.undo().unwrap().is_some());
                        assert_eq!(page.read_page_snapshot().unwrap(), before);
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn page_clipboard_pastes_legacy_blocks_or_image_in_one_undo_step() {
        let session = open(900, 600, PlaygroundOptions::default());
        session.frame();
        let slice = crate::clipboard::Slice::from_html(
            "<p><strong>Rich clipboard first</strong></p><p>Rich clipboard second</p>",
        )
        .unwrap();
        let png = crate::showcase::showcase_gradient_png();
        let source = crate::overlays::sha256_base64url(&png);
        for image in [false, true] {
            let mut item = ui::ClipboardItem::new_string_with_json_metadata(
                "Plain clipboard fallback".into(),
                serde_json::json!({"blocksuite/x-c+w": slice}),
            );
            if image {
                item.entries
                    .push(ui::ClipboardEntry::Image(ui::Image::from_bytes(
                        ui::ImageFormat::Png,
                        png.clone(),
                    )));
            }
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        view.select_document_range(
                            DocumentSelection::caret(DocPoint::new("showcase-intro", 0)),
                            window,
                            cx,
                        );
                        let before = view.page().unwrap().read_page_snapshot().unwrap();
                        ui::EntityInputHandler::paste(view, item, window, cx);
                        let after = view.page().unwrap().read_page_snapshot().unwrap();
                        let blocks: Vec<_> = after.root.iter().flat_map(BlockNode::walk).collect();
                        let intro = view
                            .page()
                            .unwrap()
                            .read_editable_text("showcase-intro")
                            .unwrap()
                            .0;
                        if image {
                            let image_count = |snapshot: &blocksuite_playground_doc::read::PageSnapshot| {
                                snapshot.root.iter().flat_map(BlockNode::walk)
                                    .filter(|block| matches!(&block.content,
                                        BlockContent::Image { source_id, .. } if *source_id == source
                                    ))
                                    .count()
                            };
                            assert_eq!(image_count(&after), image_count(&before) + 1);
                            let image = blocks.iter().find(|block| {
                                block.props.get("prop:sourceId").and_then(serde_json::Value::as_str) == Some(source.as_str())
                            }).expect("pasted image");
                            assert_eq!(image.props["prop:size"].as_u64(), Some(png.len() as u64));
                            assert_eq!(view.state.blobs.get(&source).unwrap().as_slice(), png);
                            assert!(!blocks.iter().filter_map(|b| text_content(b))
                                .any(|text| text.contains("Rich clipboard first")
                                    || text.contains("Plain clipboard fallback")));
                        } else {
                            assert!(intro.plain.starts_with("Rich clipboard first"));
                            assert!(matches!(&intro.delta[0], TextDeltaOp::Insert {
                            format: Some(attrs), ..
                        } if attrs.get("bold") == Some(&y_octo::Any::True)));
                            assert!(
                                blocks
                                    .iter()
                                    .filter_map(|b| text_content(b))
                                    .any(|text| text.starts_with("Rich clipboard second"))
                            );
                        }
                        let page = view.page_mut().unwrap();
                        let undo = page.undo().unwrap();
                        assert!(undo.is_some());
                        assert_eq!(page.read_page_snapshot().unwrap(), before);
                        view.did_edit(undo, None, window, cx);
                    })
                    .unwrap();
            });
            session.frame();
        }
    }

    #[test]
    fn clipboard_keeps_images_past_the_probe_budget_and_rejects_truncated_images() {
        let png = crate::image_cache::tests::over_budget_png();
        let truncated = b"\x89PNG\r\n\x1a\n".to_vec();
        let session = open(900, 600, PlaygroundOptions::default());
        session.frame();
        session.app.update(|cx| {
            session.window.update(cx, |view, window, cx| {
                view.select_document_range(
                    DocumentSelection::caret(DocPoint::new("showcase-intro", 0)),
                    window,
                    cx,
                );
                for (bytes, valid) in [(truncated, false), (png, true)] {
                    let source = crate::overlays::sha256_base64url(&bytes);
                    let mut item = ui::ClipboardItem::new_string(String::new());
                    item.entries = vec![ui::ClipboardEntry::Image(ui::Image::from_bytes(
                        ui::ImageFormat::Png,
                        bytes.clone(),
                    ))];
                    let slice_block = crate::clipboard::SliceBlock {
                        kind: "block".into(),
                        id: "image".into(),
                        flavour: "affine:image".into(),
                        version: Some(1),
                        props: BTreeMap::from([("sourceId".into(), serde_json::json!(source))]),
                        children: Vec::new(),
                    };
                    let slice = Slice::new("source", "page", vec![slice_block]);
                    assert_eq!(
                        view.store_clipboard_slice_blobs(
                            &slice, BTreeMap::from([(source.clone(), bytes.clone())]), cx
                        ),
                        0
                    );
                    assert_eq!(view.state.blobs.contains_key(&source), valid);
                    view.state.blobs.remove(&source);
                    if let Some((slice, _)) = view.clipboard_image_slice(&item) {
                        assert!(!slice.content[0].props.contains_key("width"));
                        assert!(!slice.content[0].props.contains_key("height"));
                    }
                    ui::EntityInputHandler::paste(view, item, window, cx);
                    let snapshot = view.page().unwrap().read_page_snapshot().unwrap();
                    let image = snapshot.root.iter().flat_map(BlockNode::walk).find(|block| {
                        matches!(&block.content, BlockContent::Image { source_id, .. } if source_id == &source)
                    });
                    assert_eq!(image.is_some(), valid);
                    if let Some(image) = image {
                        assert!(matches!(image.content, BlockContent::Image { width: None, height: None, .. }));
                        assert_eq!(view.state.blobs[&source].as_slice(), bytes);
                    } else {
                        assert!(!view.state.blobs.contains_key(&source));
                    }
                }
            }).unwrap();
        });
    }

    #[test]
    fn paste_enforces_total_blob_budget_verifies_identity_and_keeps_text() {
        const MIB: usize = 1024 * 1024;
        let blob1 = vec![b'A'; 18 * MIB];
        let blob2 = vec![b'B'; 18 * MIB];
        let id1 = crate::overlays::sha256_base64url(&blob1);
        let id2 = crate::overlays::sha256_base64url(&blob2);
        let b64_1 = "QUFB".repeat(6 * MIB);
        let b64_2 = "QkJC".repeat(6 * MIB);

        let mut slice = Slice::from_html("<p>Preserved body text</p>").unwrap();
        for (block_id, source_id) in [("att-1", id1.as_str()), ("att-2", id2.as_str())] {
            slice.content.push(crate::clipboard::SliceBlock {
                kind: "block".into(),
                id: block_id.into(),
                flavour: "affine:attachment".into(),
                version: Some(1),
                props: serde_json::from_value(serde_json::json!({
                    "sourceId": source_id,
                    "type": "application/octet-stream",
                    "name": "big.bin",
                    "size": 18 * MIB,
                }))
                .unwrap(),
                children: Vec::new(),
            });
        }
        let envelope = serde_json::json!({
            "snapshot": slice,
            "blobs": {
                (id1.clone()): {"name": "a.bin", "type": "application/octet-stream", "content": b64_1},
                (id2.clone()): {"name": "b.bin", "type": "application/octet-stream", "content": b64_2},
            }
        });
        let item = ui::ClipboardItem::new_string_with_json_metadata(
            "plain fallback".into(),
            serde_json::json!({"blocksuite/x-c+w": envelope.to_string()}),
        );

        let session = open(900, 600, PlaygroundOptions::default());
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.select_document_range(
                        DocumentSelection::caret(DocPoint::new("showcase-intro", 0)),
                        window,
                        cx,
                    );
                    ui::EntityInputHandler::paste(view, item, window, cx);
                    let snap = view.page_snapshot().unwrap();
                    let note = snap
                        .root
                        .as_ref()
                        .unwrap()
                        .children
                        .iter()
                        .find(|n| n.flavour == "affine:note")
                        .unwrap();
                    assert!(note.children.iter().any(|b| {
                        text_content(b).is_some_and(|t| t.contains("Preserved body text"))
                    }));
                    assert!(view.state.blobs.contains_key(&id1));
                    assert!(!view.state.blobs.contains_key(&id2));

                    // Spoofed identity must be rejected by store_clipboard_slice_blobs.
                    let bogus = b"wrong-payload".to_vec();
                    let spoof_id = crate::overlays::sha256_base64url(b"expected-payload");
                    let spoof_slice = Slice::new(
                        "ws",
                        "page",
                        vec![crate::clipboard::SliceBlock {
                            kind: "block".into(),
                            id: "sp1".into(),
                            flavour: "affine:attachment".into(),
                            version: Some(1),
                            props: serde_json::from_value(
                                serde_json::json!({"sourceId": spoof_id}),
                            )
                            .unwrap(),
                            children: Vec::new(),
                        }],
                    );
                    let spoof_blobs = BTreeMap::from([(spoof_id.clone(), bogus)]);
                    view.store_clipboard_slice_blobs(&spoof_slice, spoof_blobs, cx);
                    assert!(!view.state.blobs.contains_key(&spoof_id));
                })
                .unwrap();
        });
    }

    #[test]
    fn page_paste_under_transcription_keeps_callouts_and_redirects_paragraphs() {
        let session = crate::tests::open(900, 600, crate::PlaygroundOptions::default());
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    let page = view.page_mut().unwrap();
                    page.add_block(
                        "audio-1",
                        blocksuite_playground_doc::schema::BlockSpec::Attachment {
                            name: "rec.opus".into(),
                            size: 12,
                            mime_type: "audio/opus".into(),
                            source_id: "b1".into(),
                            caption: String::new(),
                            embed: true,
                        },
                        Some("showcase-note"),
                        None,
                        10,
                    )
                    .unwrap();
                    page.add_raw_block(
                        "tr-1",
                        "affine:transcription",
                        1,
                        vec![],
                        Some("audio-1"),
                        None,
                        11,
                    )
                    .unwrap();
                    page.add_block(
                        "co-1",
                        blocksuite_playground_doc::schema::BlockSpec::Callout {
                            icon: "💬".into(),
                            background_color: None,
                        },
                        Some("tr-1"),
                        None,
                        12,
                    )
                    .unwrap();
                    page.add_block(
                        "co-p1",
                        blocksuite_playground_doc::schema::BlockSpec::Paragraph {
                            paragraph_type: blocksuite_playground_doc::schema::ParagraphType::Text,
                            text: "Original".into(),
                        },
                        Some("co-1"),
                        None,
                        13,
                    )
                    .unwrap();
                    view.refresh_document();

                    // 1. Paste a callout with an editable child onto a transcription callout.
                    // The transcription keeps only callouts, and the caret lands at `"Summary"` end.
                    // Typing then edits `"Summary"` directly and Undo restores it.
                    view.editor.block_selection = vec!["co-1".into()];
                    let callout_slice = Slice::new(
                        "ws",
                        "page",
                        vec![crate::clipboard::SliceBlock {
                            kind: "block".into(),
                            id: "co-new".into(),
                            flavour: "affine:callout".into(),
                            version: Some(1),
                            props: serde_json::from_value(serde_json::json!({
                                "icon": { "type": "emoji", "unicode": "📑" }
                            }))
                            .unwrap(),
                            children: vec![crate::clipboard::SliceBlock::plain_block("Summary", 0)],
                        }],
                    );
                    let callout_item = ui::ClipboardItem::new_string_with_json_metadata(
                        "Summary".into(),
                        serde_json::json!({
                            "blocksuite/x-c+w": serde_json::json!({ "snapshot": callout_slice })
                                .to_string()
                        }),
                    );
                    view.paste_into_block_selection(&callout_item, window, cx)
                        .unwrap();
                    let snap = view.page_snapshot().unwrap();
                    let tr = snap.block("tr-1").unwrap();
                    assert!(
                        tr.children.iter().all(|c| c.flavour == "affine:callout"),
                        "transcription must only hold callouts: {:?}",
                        tr.children.iter().map(|c| &c.flavour).collect::<Vec<_>>()
                    );
                    let new_co_id = tr.children[0].id.clone();
                    let summary_id = tr.children[0].children[0].id.clone();
                    assert_eq!(
                        view.editor.selection,
                        Some(DocumentSelection::caret(DocPoint::new(&summary_id, 7)))
                    );
                    assert!(view.editor.block_selection.is_empty());

                    // Typing without resetting selection writes into `"Summary"` cleanly.
                    ui::EntityInputHandler::replace_text_in_range(view, None, "!", window, cx);
                    let snap = view.page_snapshot().unwrap();
                    assert_eq!(
                        text_content(snap.block(&summary_id).unwrap()),
                        Some("Summary!")
                    );
                    view.history(false, window, cx).unwrap();
                    let snap = view.page_snapshot().unwrap();
                    assert_eq!(
                        text_content(snap.block(&summary_id).unwrap()),
                        Some("Summary")
                    );

                    // 2. Paste an empty callout with no editable child.
                    // The editor clears the text caret and selects the pasted callout block.
                    view.editor.block_selection = vec![new_co_id];
                    let empty_callout_slice = Slice::new(
                        "ws",
                        "page",
                        vec![crate::clipboard::SliceBlock {
                            kind: "block".into(),
                            id: "co-empty".into(),
                            flavour: "affine:callout".into(),
                            version: Some(1),
                            props: serde_json::from_value(serde_json::json!({
                                "icon": { "type": "emoji", "unicode": "💬" }
                            }))
                            .unwrap(),
                            children: Vec::new(),
                        }],
                    );
                    let empty_callout_item = ui::ClipboardItem::new_string_with_json_metadata(
                        String::new(),
                        serde_json::json!({
                            "blocksuite/x-c+w": serde_json::json!({ "snapshot": empty_callout_slice })
                                .to_string()
                        }),
                    );
                    view.paste_into_block_selection(&empty_callout_item, window, cx)
                        .unwrap();
                    let snap = view.page_snapshot().unwrap();
                    let tr = snap.block("tr-1").unwrap();
                    assert_eq!(tr.children.len(), 1);
                    let empty_co_id = tr.children[0].id.clone();
                    assert!(view.editor.selection.is_none());
                    assert_eq!(view.editor.block_selection, vec![empty_co_id.clone()]);
                    assert_eq!(view.editor.block_selection_anchor.as_deref(), Some(empty_co_id.as_str()));
                    assert_eq!(view.editor.block_selection_focus.as_deref(), Some(empty_co_id.as_str()));

                    // 3. Collapsed vs expanded heading inside a pasted transcription callout.
                    // The caret always lands on the last visible editable block in layout order.
                    for (collapsed, want_heading, want_seg) in [
                        (true, "Transcript!", "Hidden segment"),
                        (false, "Transcript", "Hidden segment!"),
                    ] {
                        let cur_co_id = view.page_snapshot().unwrap().block("tr-1").unwrap().children[0]
                            .id
                            .clone();
                        view.editor.block_selection = vec![cur_co_id];
                        let h6_callout = Slice::new(
                            "ws",
                            "page",
                            vec![crate::clipboard::SliceBlock {
                                kind: "block".into(),
                                id: "co-h6".into(),
                                flavour: "affine:callout".into(),
                                version: Some(1),
                                props: serde_json::from_value(serde_json::json!({
                                    "icon": { "type": "emoji", "unicode": "💬" }
                                }))
                                .unwrap(),
                                children: vec![
                                    crate::clipboard::SliceBlock {
                                        kind: "block".into(),
                                        id: "co-h6-title".into(),
                                        flavour: "affine:paragraph".into(),
                                        version: Some(1),
                                        props: serde_json::from_value(serde_json::json!({
                                            "type": "h6",
                                            "collapsed": collapsed,
                                            "text": {
                                                "$blocksuite:internal:text$": true,
                                                "delta": [{ "insert": "Transcript" }]
                                            }
                                        }))
                                        .unwrap(),
                                        children: Vec::new(),
                                    },
                                    crate::clipboard::SliceBlock::plain_block("Hidden segment", 1),
                                ],
                            }],
                        );
                        let h6_item = ui::ClipboardItem::new_string_with_json_metadata(
                            "Transcript".into(),
                            serde_json::json!({
                                "blocksuite/x-c+w": serde_json::json!({ "snapshot": h6_callout })
                                    .to_string()
                            }),
                        );
                        view.paste_into_block_selection(&h6_item, window, cx)
                            .unwrap();
                        let snap = view.page_snapshot().unwrap();
                        let co = &snap.block("tr-1").unwrap().children[0];
                        let h6_id = co.children[0].id.clone();
                        let seg_id = co.children[1].id.clone();
                        let expected_caret = if collapsed {
                            DocPoint::new(&h6_id, "Transcript".len() as u64)
                        } else {
                            DocPoint::new(&seg_id, "Hidden segment".len() as u64)
                        };
                        assert_eq!(
                            view.editor.selection,
                            Some(DocumentSelection::caret(expected_caret)),
                            "collapsed={collapsed}"
                        );
                        ui::EntityInputHandler::replace_text_in_range(view, None, "!", window, cx);
                        let snap = view.page_snapshot().unwrap();
                        assert_eq!(
                            text_content(snap.block(&h6_id).unwrap()),
                            Some(want_heading),
                            "collapsed={collapsed}"
                        );
                        assert_eq!(
                            text_content(snap.block(&seg_id).unwrap()),
                            Some(want_seg),
                            "collapsed={collapsed}"
                        );
                        view.history(false, window, cx).unwrap();
                        let snap = view.page_snapshot().unwrap();
                        assert_eq!(
                            text_content(snap.block(&h6_id).unwrap()),
                            Some("Transcript"),
                            "collapsed={collapsed} undo heading"
                        );
                        assert_eq!(
                            text_content(snap.block(&seg_id).unwrap()),
                            Some("Hidden segment"),
                            "collapsed={collapsed} undo segment"
                        );
                    }
                    let final_co_id = view.page_snapshot().unwrap().block("tr-1").unwrap().children[0]
                        .id
                        .clone();

                    // 4. Pasting a plain paragraph onto a selected transcription callout redirects
                    // the paragraph after the owning `affine:attachment` instead of into `tr-1`.
                    view.editor.block_selection = vec![final_co_id];
                    let para_item = ui::ClipboardItem::new_string("Redirected note".into());
                    view.paste_into_block_selection(&para_item, window, cx)
                        .unwrap();
                    let snap = view.page_snapshot().unwrap();
                    let tr = snap.block("tr-1").unwrap();
                    assert!(tr.children.is_empty());
                    let note = snap.block("showcase-note").unwrap();
                    let audio_idx = note
                        .children
                        .iter()
                        .position(|c| c.id == "audio-1")
                        .unwrap();
                    assert_eq!(
                        text_content(&note.children[audio_idx + 1]),
                        Some("Redirected note")
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn page_paste_validates_nested_transcription_hierarchy() {
        use blocksuite_playground_doc::read::{BlockContent, BlockNode};

        let wrap_slice = |blocks: Vec<crate::clipboard::SliceBlock>| {
            let slice = Slice::new("ws", "page", blocks);
            ui::ClipboardItem::new_string_with_json_metadata(
                String::new(),
                serde_json::json!({
                    "blocksuite/x-c+w": serde_json::json!({ "snapshot": slice }).to_string()
                }),
            )
        };
        let block = |id: &str, flavour: &str, props: serde_json::Value, children| {
            crate::clipboard::SliceBlock {
                kind: "block".into(),
                id: id.into(),
                flavour: flavour.into(),
                version: Some(1),
                props: serde_json::from_value(props).unwrap(),
                children,
            }
        };

        let invalid_cases = [
            (
                "attachment -> transcription -> paragraph",
                wrap_slice(vec![block(
                    "a1",
                    "affine:attachment",
                    serde_json::json!({"name": "a.opus", "type": "audio/opus", "embed": true}),
                    vec![block(
                        "t1",
                        "affine:transcription",
                        serde_json::json!({}),
                        vec![crate::clipboard::SliceBlock::plain_block("bad", 0)],
                    )],
                )]),
            ),
            (
                "bare transcription directly into note",
                wrap_slice(vec![block(
                    "t2",
                    "affine:transcription",
                    serde_json::json!({}),
                    Vec::new(),
                )]),
            ),
            (
                "attachment -> paragraph",
                wrap_slice(vec![block(
                    "a3",
                    "affine:attachment",
                    serde_json::json!({"name": "a.opus", "type": "audio/opus", "embed": true}),
                    vec![crate::clipboard::SliceBlock::plain_block("bad", 0)],
                )]),
            ),
        ];

        for (label, item) in invalid_cases {
            let session = open(900, 600, PlaygroundOptions::default());
            session.frame();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        let before_snap = view.page_snapshot().unwrap();
                        let before_count =
                            before_snap.root.iter().flat_map(BlockNode::walk).count();
                        let before_intro =
                            text_content(before_snap.block("showcase-intro").unwrap())
                                .unwrap()
                                .to_owned();
                        view.select_document_range(
                            DocumentSelection::caret(DocPoint::new("showcase-intro", 0)),
                            window,
                            cx,
                        );
                        ui::EntityInputHandler::paste(view, item, window, cx);
                        let after_snap = view.page_snapshot().unwrap();
                        assert_eq!(
                            after_snap.root.iter().flat_map(BlockNode::walk).count(),
                            before_count,
                            "{label}: block count must not change"
                        );
                        assert_eq!(
                            text_content(after_snap.block("showcase-intro").unwrap()),
                            Some(before_intro.as_str()),
                            "{label}: target text must stay untouched"
                        );
                    })
                    .unwrap();
            });
        }

        // Valid full audio attachment -> transcription -> callout -> paragraph tree preserves all fields.
        let valid_item = wrap_slice(vec![block(
            "a-ok",
            "affine:attachment",
            serde_json::json!({
                "name": "Voice.opus",
                "size": 2048,
                "type": "audio/opus",
                "sourceId": "blob-ok",
                "embed": true
            }),
            vec![block(
                "tr-ok",
                "affine:transcription",
                serde_json::json!({
                    "jobId": "job-99",
                    "createdBy": "u-9",
                    "transcription": { "sourceAudio": { "channels": 1, "durationMs": 5000 } }
                }),
                vec![block(
                    "co-ok",
                    "affine:callout",
                    serde_json::json!({ "icon": { "type": "emoji", "unicode": "💬" } }),
                    vec![crate::clipboard::SliceBlock::plain_block("Spoken line", 0)],
                )],
            )],
        )]);
        let session = open(900, 600, PlaygroundOptions::default());
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.select_document_range(
                        DocumentSelection::caret(DocPoint::new("showcase-intro", 0)),
                        window,
                        cx,
                    );
                    ui::EntityInputHandler::paste(view, valid_item, window, cx);
                    let snap = view.page_snapshot().unwrap();
                    let tr = snap
                        .root
                        .iter()
                        .flat_map(BlockNode::walk)
                        .find(|b| matches!(b.content, BlockContent::Transcription(_)))
                        .expect("valid transcription must be pasted");
                    if let BlockContent::Transcription(data) = &tr.content {
                        assert_eq!(data.job_id.as_deref(), Some("job-99"));
                        assert_eq!(data.created_by.as_deref(), Some("u-9"));
                    }
                    assert_eq!(tr.children.len(), 1);
                    assert_eq!(tr.children[0].flavour, "affine:callout");
                    assert_eq!(
                        text_content(&tr.children[0].children[0]),
                        Some("Spoken line")
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn edgeless_active_note_paste_under_transcription_uses_fresh_layout() {
        let opts = PlaygroundOptions {
            mode: crate::PlaygroundMode::Edgeless,
            ..Default::default()
        };
        let session = open(1000, 700, opts);
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, _, _| {
                    let page = view.page_mut().unwrap();
                    page.add_block(
                        "audio-1",
                        blocksuite_playground_doc::schema::BlockSpec::Attachment {
                            name: "rec.opus".into(),
                            size: 12,
                            mime_type: "audio/opus".into(),
                            source_id: "b1".into(),
                            caption: String::new(),
                            embed: true,
                        },
                        Some("showcase-note"),
                        None,
                        10,
                    )
                    .unwrap();
                    page.add_raw_block(
                        "tr-1",
                        "affine:transcription",
                        1,
                        vec![],
                        Some("audio-1"),
                        None,
                        11,
                    )
                    .unwrap();
                    page.add_block(
                        "co-1",
                        blocksuite_playground_doc::schema::BlockSpec::Callout {
                            icon: "💬".into(),
                            background_color: None,
                        },
                        Some("tr-1"),
                        None,
                        12,
                    )
                    .unwrap();
                    page.add_block(
                        "co-p1",
                        blocksuite_playground_doc::schema::BlockSpec::Paragraph {
                            paragraph_type: blocksuite_playground_doc::schema::ParagraphType::Text,
                            text: "Original".into(),
                        },
                        Some("co-1"),
                        None,
                        13,
                    )
                    .unwrap();
                    view.refresh_document();
                })
                .unwrap();
        });
        // Render one warm frame to populate `edgeless.note_flows` before pasting.
        session.frame();

        let make_item = |callout: crate::clipboard::SliceBlock| {
            let slice = Slice::new("ws", "page", vec![callout]);
            ui::ClipboardItem::new_string_with_json_metadata(
                String::new(),
                serde_json::json!({
                    "blocksuite/x-c+w": serde_json::json!({ "snapshot": slice }).to_string()
                }),
            )
        };
        let callout =
            |id: &str, children: Vec<crate::clipboard::SliceBlock>| crate::clipboard::SliceBlock {
                kind: "block".into(),
                id: id.into(),
                flavour: "affine:callout".into(),
                version: Some(1),
                props: serde_json::from_value(serde_json::json!({
                    "icon": { "type": "emoji", "unicode": "💬" }
                }))
                .unwrap(),
                children,
            };

        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.edgeless.authoring.inline_edit =
                        Some(crate::edgeless::EdgelessInlineEdit::SpatialBlock {
                            block_id: "showcase-note".into(),
                            is_note: true,
                            created_new: false,
                        });
                    assert!(view.edgeless.cached_note_layout("showcase-note").is_some());

                    // 1. Paste a plain Summary callout without an intermediate frame.
                    // The caret lands at `"Summary"` end and immediate typing edits it.
                    view.editor.block_selection = vec!["co-1".into()];
                    let sum_item = make_item(callout(
                        "co-sum",
                        vec![crate::clipboard::SliceBlock::plain_block("Summary", 0)],
                    ));
                    view.paste_into_block_selection(&sum_item, window, cx)
                        .unwrap();
                    let snap = view.page_snapshot().unwrap();
                    let sum_id = snap.block("tr-1").unwrap().children[0].children[0]
                        .id
                        .clone();
                    assert_eq!(
                        view.editor.selection,
                        Some(DocumentSelection::caret(DocPoint::new(&sum_id, 7)))
                    );
                    assert!(view.editor.block_selection.is_empty());
                    ui::EntityInputHandler::replace_text_in_range(view, None, "!", window, cx);
                    assert_eq!(
                        text_content(view.page_snapshot().unwrap().block(&sum_id).unwrap()),
                        Some("Summary!")
                    );
                    view.history(false, window, cx).unwrap();
                    assert_eq!(
                        text_content(view.page_snapshot().unwrap().block(&sum_id).unwrap()),
                        Some("Summary")
                    );

                    // 2. Paste collapsed and expanded h6 callouts without an intermediate frame.
                    for (collapsed, want_h6, want_seg) in [
                        (true, "Transcript!", "Hidden segment"),
                        (false, "Transcript", "Hidden segment!"),
                    ] {
                        let cur_co = view
                            .page_snapshot()
                            .unwrap()
                            .block("tr-1")
                            .unwrap()
                            .children[0]
                            .id
                            .clone();
                        view.editor.block_selection = vec![cur_co];
                        let h6_item = make_item(callout(
                            "co-h6",
                            vec![
                                crate::clipboard::SliceBlock {
                                    kind: "block".into(),
                                    id: "h6-1".into(),
                                    flavour: "affine:paragraph".into(),
                                    version: Some(1),
                                    props: serde_json::from_value(serde_json::json!({
                                        "type": "h6",
                                        "collapsed": collapsed,
                                        "text": {
                                            "$blocksuite:internal:text$": true,
                                            "delta": [{ "insert": "Transcript" }]
                                        }
                                    }))
                                    .unwrap(),
                                    children: Vec::new(),
                                },
                                crate::clipboard::SliceBlock::plain_block("Hidden segment", 1),
                            ],
                        ));
                        view.paste_into_block_selection(&h6_item, window, cx)
                            .unwrap();
                        let snap = view.page_snapshot().unwrap();
                        let co = &snap.block("tr-1").unwrap().children[0];
                        let h6_id = co.children[0].id.clone();
                        let seg_id = co.children[1].id.clone();
                        let want_caret = if collapsed {
                            DocPoint::new(&h6_id, "Transcript".len() as u64)
                        } else {
                            DocPoint::new(&seg_id, "Hidden segment".len() as u64)
                        };
                        assert_eq!(
                            view.editor.selection,
                            Some(DocumentSelection::caret(want_caret)),
                            "edgeless collapsed={collapsed}"
                        );
                        ui::EntityInputHandler::replace_text_in_range(view, None, "!", window, cx);
                        let snap = view.page_snapshot().unwrap();
                        assert_eq!(
                            text_content(snap.block(&h6_id).unwrap()),
                            Some(want_h6),
                            "edgeless collapsed={collapsed}"
                        );
                        assert_eq!(
                            text_content(snap.block(&seg_id).unwrap()),
                            Some(want_seg),
                            "edgeless collapsed={collapsed}"
                        );
                        view.history(false, window, cx).unwrap();
                        let snap = view.page_snapshot().unwrap();
                        assert_eq!(
                            text_content(snap.block(&h6_id).unwrap()),
                            Some("Transcript")
                        );
                        assert_eq!(
                            text_content(snap.block(&seg_id).unwrap()),
                            Some("Hidden segment")
                        );
                    }

                    // 3. Paste an empty callout without an intermediate frame.
                    let cur_co = view
                        .page_snapshot()
                        .unwrap()
                        .block("tr-1")
                        .unwrap()
                        .children[0]
                        .id
                        .clone();
                    view.editor.block_selection = vec![cur_co];
                    let empty_item = make_item(callout("co-empty", Vec::new()));
                    view.paste_into_block_selection(&empty_item, window, cx)
                        .unwrap();
                    let empty_id = view
                        .page_snapshot()
                        .unwrap()
                        .block("tr-1")
                        .unwrap()
                        .children[0]
                        .id
                        .clone();
                    assert!(view.editor.selection.is_none());
                    assert_eq!(view.editor.block_selection, vec![empty_id.clone()]);
                    assert_eq!(
                        view.editor.block_selection_anchor.as_deref(),
                        Some(empty_id.as_str())
                    );
                    assert_eq!(
                        view.editor.block_selection_focus.as_deref(),
                        Some(empty_id.as_str())
                    );
                })
                .unwrap();
        });
    }
}
