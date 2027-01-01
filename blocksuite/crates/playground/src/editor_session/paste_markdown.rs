//! Plain-text URL linkification, URL-over-selection linking, and Markdown paste helpers.

use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, BlockNode},
    session::FormatWrite,
};
use serde_json::Value;
use y_octo::{Any, TextAttributes};

use super::*;
use crate::block_flow::FlowKind;

/// Resolve the paste destination and validate the nested block tree.
/// Redirects non-callout slices out of `affine:transcription` and appends a trailing paragraph
/// when needed. Returns `None` if the slice violates parent-child rules.
pub(super) fn resolve_paste_dest(
    snapshot: &PageSnapshot,
    node: &BlockNode,
    id: &str,
    title: bool,
    discard_empty: bool,
    block_dest: Option<&(String, usize)>,
    slice: &mut crate::clipboard::Slice,
) -> Option<Option<(String, usize)>> {
    let is_tr = |pid: &str| {
        snapshot
            .block(pid)
            .is_some_and(|p| matches!(p.content, BlockContent::Transcription(_)))
    };
    let raw_dest: Option<(String, usize)> = if let Some((parent_id, slot)) = block_dest {
        Some((parent_id.clone(), *slot + usize::from(!discard_empty)))
    } else if title {
        node.children
            .iter()
            .find(|n| n.is_page_visible_note())
            .map(|n| (n.id.clone(), 0))
    } else {
        parent_of(snapshot, id).map(|(p, slot)| (p.id.clone(), slot + usize::from(!discard_empty)))
    };
    let dest = match raw_dest {
        Some((pid, slot))
            if is_tr(&pid) && slice.content.iter().any(|b| b.flavour != "affine:callout") =>
        {
            let (host, at) = paragraph_slot(snapshot, snapshot.block(&pid).unwrap(), slot);
            Some((host.id.clone(), at))
        }
        other => other,
    };
    let dest_flavour = dest
        .as_ref()
        .and_then(|(pid, _)| snapshot.block(pid))
        .map(|p| p.flavour.as_str());
    if !slice
        .content
        .iter()
        .all(|b| b.has_valid_hierarchy(dest_flavour))
    {
        return None;
    }
    if !dest.as_ref().is_some_and(|(pid, _)| is_tr(pid))
        && !slice.content.last().is_some_and(|b| b.editable())
    {
        slice
            .content
            .push(crate::clipboard::SliceBlock::plain_block(
                "",
                slice.content.len(),
            ));
    }
    Some(dest)
}

impl PlaygroundView {
    /// Return the flow layout of the active editing surface for the current document snapshot.
    /// In Edgeless mode, refreshes the scene cache so the active Note reflects the latest edit.
    fn fresh_active_flow_layout(
        &mut self,
        w: &ui::Window,
        cx: &ui::Context<Self>,
    ) -> Option<std::rc::Rc<FlowLayout>> {
        if self.mode == crate::PlaygroundMode::Page {
            return self.current_flow_layout(w);
        }
        let snapshot = self.snapshot.clone()?;
        let palette = crate::theme::Palette::new(self.theme);
        let (_, vp_size) = self.canvas_rect(w);
        let (_, preview_rev) = self.preview_revisions();
        let offset_at = self.utc_offset_resolver();
        let doc_dir = self
            .custom_doc_directory
            .as_deref()
            .unwrap_or(&self.default_doc_directory);
        let input = crate::edgeless::EdgelessRenderInput {
            snapshot: &snapshot,
            doc_rev: self.doc_rev,
            env_rev: self.env_rev,
            preview_rev,
            preedit_nonce: 0,
            theme: self.theme,
            palette: &palette,
            page_titles: &self.page_titles,
            images: &self.images,
            pdf_previews: Some(&self.pdf_previews),
            audio_paints: None,
            doc_directory: Some(doc_dir),
            viewport_width: f32::from(vp_size.width).max(1.0),
            viewport_height: f32::from(vp_size.height).max(1.0),
            direction: w.layout_direction(),
            locale: self.locale,
            form_factor: self.form_factor,
            utc_offset_minutes: self.local_calendar_now(cx).1,
            utc_offset_at: Some(&offset_at),
            editing_selection: None,
            local_collapsed: Some(&self.flow.local_collapsed),
            default_code_line_numbers: self.default_code_line_numbers,
        };
        let _ = crate::edgeless::prepare_edgeless_scene(&mut self.edgeless, &input, w);
        self.flow_layout()
    }

    /// Place the caret at the end of the last visible editable block in `pasted_ids`.
    /// Falls back to a block selection on `fallback_id` when no visible editable child exists.
    pub(super) fn select_pasted_container_caret(
        &mut self,
        pasted_ids: &std::collections::HashSet<String>,
        fallback_id: String,
        w: &mut ui::Window,
        cx: &mut ui::Context<Self>,
    ) {
        let caret = self.fresh_active_flow_layout(w, cx).and_then(|layout| {
            layout
                .blocks
                .iter()
                .rev()
                .find(|b| pasted_ids.contains(&b.block_id) && b.editable())
                .map(|b| {
                    let len = b.body.text.as_ref().map_or(0, |t| t.plain_utf16_len as u64);
                    (b.block_id.clone(), len)
                })
        });
        self.clear_block_selection_fields();
        if let Some((caret_id, caret_pos)) = caret {
            self.editor.selection =
                Some(DocumentSelection::caret(DocPoint::new(caret_id, caret_pos)));
            self.reset_caret_blink(cx);
        } else {
            self.editor.selection = None;
            self.editor.block_selection = vec![fallback_id.clone()];
            self.editor.block_selection_anchor = Some(fallback_id.clone());
            self.editor.block_selection_focus = Some(fallback_id);
        }
        self.announce_selection(cx);
        w.notify_text_selection_changed(&self.editor_focus);
    }
}

/// Return a sanitized `http://` or `https://` URL when `raw` is a single URL with no whitespace.
pub(crate) fn single_http_url(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.chars().any(char::is_whitespace) {
        return None;
    }
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next()?;
    if host.is_empty() {
        return None;
    }
    crate::clipboard::sanitize::sanitize_url(raw)
}

/// True when `raw` contains block/inline Markdown syntax or a bare `http(s)://` URL.
fn looks_like_markdown_or_url(raw: &str) -> bool {
    if raw.contains("http://") || raw.contains("https://") {
        return true;
    }
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with("```")
            || t == "$$"
            || t.starts_with("> ")
            || t.starts_with("- ")
            || t.starts_with("* ")
            || t.starts_with("+ ")
            || t.starts_with("|")
            || matches!(t, "---" | "***" | "___")
        {
            return true;
        }
        let hashes = t.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            return true;
        }
        let digits = t.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && t[digits..].starts_with(". ") {
            return true;
        }
    }
    raw.contains("**")
        || raw.contains("~~")
        || raw.contains("](")
        || raw.contains('`')
        || has_paired_single_star(raw)
        || has_paired_inline_math(raw)
}

fn has_paired_inline_math(s: &str) -> bool {
    let mut rest = s;
    while let Some(idx) = rest.find('$') {
        let after = &rest[idx + 1..];
        if let Some(double_after) = after.strip_prefix('$') {
            if let Some((tex, _)) = double_after.split_once("$$")
                && !tex.trim().is_empty()
                && !tex.contains('\n')
            {
                return true;
            }
            rest = double_after;
            continue;
        }
        if !after.starts_with(char::is_whitespace)
            && let Some((tex, tail)) = after.split_once('$')
            && !tex.is_empty()
            && !tex.contains('\n')
            && !tex.ends_with(char::is_whitespace)
            && !tail.starts_with(|c: char| c.is_ascii_digit())
        {
            return true;
        }
        rest = after;
    }
    false
}

fn has_paired_single_star(s: &str) -> bool {
    let mut rest = s;
    while let Some(idx) = rest.find('*') {
        let after = &rest[idx + 1..];
        if let Some(stripped) = after.strip_prefix('*') {
            rest = stripped;
            continue;
        }
        if let Some((body, _)) = after.split_once('*')
            && !body.is_empty()
            && !body.contains('\n')
        {
            return true;
        }
        rest = after;
    }
    false
}

/// Parse plain clipboard text into a `Slice` with URL linkification and Markdown structure
/// when applicable. Returns `None` when `raw` is ordinary plain text.
pub(crate) fn plain_text_paste_slice(raw: &str) -> Option<(crate::clipboard::Slice, bool)> {
    if let Some(url) = single_http_url(raw) {
        let slice = crate::clipboard::Slice::from_markdown(&url)?;
        return Some((slice, false));
    }
    if !looks_like_markdown_or_url(raw) {
        return None;
    }
    let slice = crate::clipboard::Slice::from_markdown(raw)?;
    let has_block_structure = slice.content.iter().any(|b| {
        b.flavour != "affine:paragraph"
            || b.props.get("type").and_then(Value::as_str) != Some("text")
            || !b.children.is_empty()
    });
    Some((slice, has_block_structure))
}

impl PlaygroundView {
    /// Shared body-selection paste entry used by both `Cmd+V` and the context menu:
    /// applies URL-over-selection linking and plain-text Markdown/URL parsing when applicable.
    pub(crate) fn paste_body_clipboard_item(
        &mut self,
        item: &ui::ClipboardItem,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_editor_write_blocked() {
            return;
        }
        if let Some(result) = self.paste_body_clipboard_image(item, w, cx) {
            if let Err(err) = result {
                eprintln!("clipboard image paste: {err}");
            }
            return;
        }
        match self.try_paste_url_as_link(item, w, cx) {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => {
                eprintln!("clipboard url link paste: {e}");
                return;
            }
        }
        if let Some((mut slice, mut rich, blobs, skipped)) =
            crate::clipboard::read_slice_with_blobs_within(
                item,
                crate::clipboard::MAX_CLIPBOARD_BLOB_BYTES,
                crate::clipboard::MAX_CLIPBOARD_TOTAL_BLOB_BYTES,
            )
        {
            if !rich
                && self.selection_accepts_markdown_paste()
                && let Some(raw) = item.text()
                && let Some((md_slice, md_rich)) = plain_text_paste_slice(&raw)
            {
                slice = md_slice;
                rich = md_rich;
            }
            if let Err(e) = self.paste_slice_with_blobs(slice, rich, blobs, skipped, w, cx) {
                eprintln!("clipboard paste: {e}");
            }
        }
    }

    /// When the editor has a non-empty formattable body selection (excluding Title and Code)
    /// and the clipboard holds a single `http(s)://` URL (not a BlockSuite snapshot),
    /// apply that URL as a `link` mark across the selection in one undo step instead of
    /// replacing the selected text.
    pub(crate) fn try_paste_url_as_link(
        &mut self,
        item: &ui::ClipboardItem,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if self.is_editor_write_blocked() {
            return Ok(false);
        }
        let Some(sel) = self.editor.selection.clone() else {
            return Ok(false);
        };
        if sel.empty() {
            return Ok(false);
        }
        let Some(raw) = item.text() else {
            return Ok(false);
        };
        let Some(url) = single_http_url(&raw) else {
            return Ok(false);
        };
        if crate::clipboard::has_block_snapshot(item) {
            return Ok(false);
        }
        let Some(layout) = self.current_flow_layout(w) else {
            return Ok(false);
        };
        let Some((start, end, a, b, _)) = sel.ordered(&layout) else {
            return Ok(false);
        };
        let mut ranges: Vec<(String, u64, u64)> = Vec::new();
        for block in &layout.blocks[a..=b] {
            let from = if block.block_id == start.block_id {
                start.offset()
            } else {
                0
            };
            let to = if block.block_id == end.block_id {
                end.offset()
            } else {
                block.body.plain.encode_utf16().count() as u64
            };
            if !block.editable() || to <= from {
                continue;
            }
            if !matches!(block.body.kind, FlowKind::Paragraph(_) | FlowKind::List(_)) {
                return Ok(false);
            }
            ranges.push((block.block_id.clone(), from, to - from));
        }
        if ranges.is_empty() {
            return Ok(false);
        }
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let before = sel.snapshot(page)?;
        page.stop_capturing()?;
        let attrs = TextAttributes::from([("link".to_owned(), Any::String(url))]);
        let formats: Vec<FormatWrite<'_>> = ranges
            .iter()
            .map(|(id, from, len)| (id.as_str(), "prop:text", *from, *len, attrs.clone()))
            .collect();
        let commit = page.format_text_and_props(&[], &formats, now)?;
        if commit.is_some() {
            page.set_undo_selection_snapshot(before)?;
        }
        self.editor.last_typing = None;
        let dirty = (a == b).then_some(start.block_id.as_str());
        drop(layout);
        self.did_edit(commit, dirty, w, cx);
        Ok(true)
    }

    /// True when the current text selection starts in a non-Code, non-Title body block.
    pub(crate) fn selection_accepts_markdown_paste(&self) -> bool {
        let Some(sel) = self.editor.selection.as_ref() else {
            return false;
        };
        let Some(snapshot) = self.page_snapshot() else {
            return false;
        };
        let Some(node) = snapshot.block(&sel.focus.block_id) else {
            return false;
        };
        !matches!(
            node.content,
            BlockContent::Page { .. } | BlockContent::Code { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_url_and_markdown_plain_text_detection_table() {
        assert_eq!(
            single_http_url("https://affine.pro/docs").as_deref(),
            Some("https://affine.pro/docs")
        );
        assert_eq!(single_http_url("https://affine.pro with space"), None);
        assert_eq!(single_http_url("javascript:alert(1)"), None);

        let (url_slice, rich) = plain_text_paste_slice("https://example.org").unwrap();
        assert!(!rich);
        assert_eq!(url_slice.content[0].plain(), "https://example.org");
        assert_eq!(
            url_slice.content[0].props["text"]["delta"][0]["attributes"]["link"],
            "https://example.org"
        );

        let (md_slice, md_rich) =
            plain_text_paste_slice("# Title\n- item with **bold** and https://affine.pro").unwrap();
        assert!(md_rich);
        assert_eq!(md_slice.content.len(), 2);
        assert_eq!(md_slice.content[0].props["type"], "h1");
        assert_eq!(md_slice.content[1].flavour, "affine:list");

        assert!(plain_text_paste_slice("plain line\nsecond line").is_none());
        assert!(plain_text_paste_slice("Costs $5 and $10 total").is_none());

        for (raw, expected_tex, expected_plain) in [
            ("$$E=mc^2$$", "E=mc^2", " "),
            ("Energy $$E = mc^2$$ holds", "E = mc^2", "Energy   holds"),
            ("$a^2 + b^2 = c^2$", "a^2 + b^2 = c^2", " "),
        ] {
            let (slice, _) = plain_text_paste_slice(raw).expect("inline math must parse");
            assert_eq!(slice.content.len(), 1, "raw={raw}");
            assert_eq!(slice.content[0].plain(), expected_plain, "raw={raw}");
            let delta = slice.content[0].props["text"]["delta"].as_array().unwrap();
            assert!(
                delta
                    .iter()
                    .any(|op| op["attributes"]["latex"] == expected_tex),
                "expected latex={expected_tex:?} for raw={raw:?}, got {delta:?}"
            );
            assert!(
                !slice.content[0].plain().contains('$'),
                "raw={raw:?} must not leave stray `$` literals: {:?}",
                slice.content[0].plain()
            );
        }
    }

    #[test]
    fn select_pasted_container_caret_resets_caret_blink_and_fresh_layout_matches_local_tz() {
        let session = crate::tests::open(1280, 800, crate::PlaygroundOptions::default());
        session.headless.request_frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, w, cx| {
                    view.caret_focus = CaretFocus::Focused;
                    let mut pasted_ids = std::collections::HashSet::new();
                    pasted_ids.insert("showcase-intro".to_string());
                    view.editor.selection = None;
                    view.caret_blink_task = None;
                    view.select_pasted_container_caret(
                        &pasted_ids,
                        "showcase-intro".to_string(),
                        w,
                        cx,
                    );

                    assert!(view.caret_blink_running());
                    assert_eq!(view.caret_blink_alpha(view.now_ms(cx)), 1.0);
                })
                .unwrap();
        });

        let edgeless_session = crate::tests::open(
            1280,
            800,
            crate::PlaygroundOptions {
                mode: crate::PlaygroundMode::Edgeless,
                ..Default::default()
            },
        );
        let note_id = edgeless_session.view(|view, _| {
            view.page_snapshot()
                .unwrap()
                .root
                .as_ref()
                .unwrap()
                .children
                .iter()
                .find(|n| n.is_page_visible_note())
                .unwrap()
                .id
                .clone()
        });
        edgeless_session.headless.request_frame();
        edgeless_session.app.update(|cx| {
            edgeless_session
                .window
                .update(cx, |view, w, cx| {
                    view.set_calendar_clock(Some(std::rc::Rc::new(|| (1_700_000_000_000, 540))));
                    assert!(view.edgeless_begin_inline_edit(&note_id, w, cx));
                })
                .unwrap();
        });
        edgeless_session.headless.request_frame();
        edgeless_session.app.update(|cx| {
            edgeless_session
                .window
                .update(cx, |view, w, cx| {
                    let cached = view.edgeless.cached_note_layout(&note_id).unwrap();
                    let fresh = view.fresh_active_flow_layout(w, cx).unwrap();
                    assert!(std::rc::Rc::ptr_eq(&cached, &fresh));
                })
                .unwrap();
        });
    }

    #[test]
    fn url_paste_links_the_selection_directly_like_the_structural_edit() {
        use blocksuite_playground_doc::{
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
        };

        const URL: &str = "https://affine.pro/docs";
        const LINES: [&str; 3] = ["First 😀 line", "Second line", "Third line"];

        let load = || {
            let mut built = PageDocSession::new(crate::HOME_PAGE_ID, 9).unwrap();
            built
                .untracked_edit(|page| {
                    let title = "Links".into();
                    page.add_block("root", BlockSpec::Page { title }, None, None, 0)?;
                    page.add_block(
                        "note",
                        BlockSpec::Note { xywh: None },
                        Some("root"),
                        None,
                        0,
                    )?;
                    for (n, text) in LINES.into_iter().enumerate() {
                        let spec = BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: text.into(),
                        };
                        page.add_block(format!("p{n}"), spec, Some("note"), None, 0)?;
                    }
                    Ok(())
                })
                .unwrap();
            let bytes = built.encode_update_v1().unwrap();
            let mut doc = crate::DocState::new("links", 22).unwrap();
            doc.workspace
                .create_page(crate::HOME_PAGE_ID, "Links", 0)
                .unwrap();
            let page = doc.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
            page.apply_remote_update_v1(&bytes).unwrap();
            doc
        };
        let item = ui::ClipboardItem::new_string(URL.into());
        let linked = |view: &PlaygroundView| -> Vec<String> {
            (0..LINES.len())
                .map(|n| {
                    let node = view.page_snapshot().unwrap().block(&format!("p{n}"));
                    let BlockContent::Paragraph { text, .. } = &node.unwrap().content else {
                        panic!("expected a paragraph");
                    };
                    text.delta
                        .iter()
                        .filter_map(|op| match op {
                            y_octo::TextDeltaOp::Insert {
                                insert: y_octo::TextInsert::Text(text),
                                format: Some(marks),
                            } if marks.get("link") == Some(&Any::String(URL.into())) => {
                                Some(text.as_str())
                            }
                            _ => None,
                        })
                        .collect()
                })
                .collect()
        };

        let session = crate::tests::open(900, 600, crate::PlaygroundOptions::default());
        session.headless.request_frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, w, cx| {
                    for (anchor, focus, expected) in [
                        (("p0", 6), ("p0", 13), ["😀 line", "", ""]),
                        (("p1", 6), ("p1", 0), ["", "Second", ""]),
                        (("p0", 6), ("p2", 5), ["😀 line", "Second line", "Third"]),
                    ] {
                        let selection = DocumentSelection {
                            anchor: DocPoint::new(anchor.0, anchor.1),
                            focus: DocPoint::new(focus.0, focus.1),
                        };
                        let mut runs = Vec::new();
                        for structural in [false, true] {
                            let mut doc = load();
                            if structural {
                                // Raw session access makes the document refuse the direct path.
                                let page = doc.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
                                let _ = page.inner_mut();
                            }
                            view.set_document(doc, cx);
                            view.select_document_range(selection.clone(), w, cx);
                            let mut states = Vec::new();
                            let mut record = |view: &PlaygroundView| {
                                states.push(view.page().unwrap().encode_update_v1().unwrap());
                            };
                            assert!(view.try_paste_url_as_link(&item, w, cx).unwrap());
                            assert_eq!(view.page().unwrap().has_validation_shadow(), structural);
                            assert_eq!(linked(view), expected);
                            record(view);
                            view.history(false, w, cx).unwrap();
                            assert_eq!(linked(view), ["", "", ""]);
                            assert_eq!(view.document_selection(), Some(&selection));
                            assert!(!view.page().unwrap().can_undo());
                            record(view);
                            view.history(true, w, cx).unwrap();
                            assert_eq!(linked(view), expected);
                            record(view);
                            runs.push(states);
                        }
                        assert!(runs[0] == runs[1], "{anchor:?}..{focus:?}");
                    }

                    // A block that the document lost after the last layout fails the whole paste.
                    view.set_document(load(), cx);
                    let selection = DocumentSelection {
                        anchor: DocPoint::new("p0", 0),
                        focus: DocPoint::new("p2", 5),
                    };
                    view.select_document_range(selection, w, cx);
                    let page = view.page_mut().unwrap();
                    page.structural_edit(0, |page| {
                        page.delete_blocks_and_elements_with_connectors(&["p1"], &[], 0)
                            .map(drop)
                    })
                    .unwrap();
                    let before = page.encode_update_v1().unwrap();
                    let commits = page.local_commits();
                    assert!(view.try_paste_url_as_link(&item, w, cx).is_err());
                    let page = view.page().unwrap();
                    assert_eq!(page.encode_update_v1().unwrap(), before);
                    assert_eq!(page.local_commits(), commits);
                })
                .unwrap();
        });
    }
}
