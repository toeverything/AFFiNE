//! Action handlers for the non-focus-stealing `link-popup` / `reference-popup` capsule:
//! `Open`, `Edit`, `EditAlias`, `Copy`, `ConvertToCard`, `ConvertToEmbed`, and `Unlink`,
//! matching BlockSuite `0.27.5` `link/configs/toolbar.ts` and `reference/configs/toolbar.ts`.

use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::{schema::BlockSpec, session::FormatWrite};
use ui::{ClipboardItem, Context, Window};
use y_octo::{Any, SessionValue, TextAttributes};

use crate::{
    PlaygroundView,
    editor_session::{DocPoint, DocumentSelection},
};

use super::{
    LinkPopupAction, LinkPopupTarget, OverlayEvent, ReferenceOpenMode, SelectionFormatKind,
    bounding_rect, card_embed_kind_for_url, embed_view_kind_for_url, find_parent,
    open_doc_request_from_reference, sanitize_external_url,
};

fn slice_utf16_range(text: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let s = start.min(units.len());
    let e = end.min(units.len());
    if s >= e {
        String::new()
    } else {
        String::from_utf16_lossy(&units[s..e])
    }
}

impl PlaygroundView {
    /// Handle actions emitted by the lightweight link / `@reference` capsule.
    pub(in crate::overlays) fn handle_link_popup_event(
        &mut self,
        event: &OverlayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let OverlayEvent::LinkPopupAction(action) = event else {
            return false;
        };
        let Some((mut target, anchor)) = self
            .overlays
            .link_popup()
            .map(|popup| (popup.target.clone(), popup.anchor.clone()))
        else {
            return true;
        };
        let now_ms = self.now_ms(cx);
        let read_only_action = matches!(
            action,
            LinkPopupAction::Open
                | LinkPopupAction::ToggleOpenMenu
                | LinkPopupAction::SwitchToViewMenu
                | LinkPopupAction::OpenInNewTab
                | LinkPopupAction::OpenInSplitView
                | LinkPopupAction::OpenInCenterPeek
                | LinkPopupAction::Copy
        );
        let readonly = self.link_popup_readonly();
        // Writes that move focus or replace the selection with another target commit an active
        // composition first so its text stays in the document. `Unlink` keeps it open.
        if !read_only_action && *action != LinkPopupAction::Unlink && !readonly {
            self.commit_active_preedit(window, cx);
        }
        let Some(anchor) = anchor else {
            self.overlays.close_link_popup(now_ms);
            cx.notify();
            return true;
        };
        let Some(found) = self.find_inline(&anchor) else {
            self.overlays.close_link_popup(now_ms);
            cx.notify();
            return true;
        };
        let range = found.range();
        target.move_to(found.block_id, range);
        let (doc_text, live_spans, live_reference) = (found.text, found.spans, found.reference);
        match (action, target) {
            (LinkPopupAction::Open, LinkPopupTarget::Link { url, .. }) => {
                self.overlays.close_link_popup(now_ms);
                if let Some(clean) = sanitize_external_url(&url) {
                    self.open_editor_url(clean, cx);
                }
                cx.notify();
            }
            (LinkPopupAction::ToggleOpenMenu, LinkPopupTarget::Reference { .. }) => {
                self.overlays.toggle_link_open_menu();
                cx.notify();
                return true;
            }
            (LinkPopupAction::SwitchToViewMenu, LinkPopupTarget::Reference { .. }) => {
                self.overlays.switch_link_open_menu_to_view();
                cx.notify();
                return true;
            }
            (LinkPopupAction::Open, LinkPopupTarget::Reference { page_id, .. }) => {
                self.overlays.close_link_popup(now_ms);
                let req = open_doc_request_from_reference(
                    page_id,
                    ReferenceOpenMode::ActiveView,
                    live_reference.as_ref(),
                );
                self.dispatch_open_doc_request(req, window, cx);
            }
            (
                LinkPopupAction::OpenInNewTab
                | LinkPopupAction::OpenInSplitView
                | LinkPopupAction::OpenInCenterPeek,
                LinkPopupTarget::Reference { page_id, .. },
            ) => {
                self.overlays.close_link_popup(now_ms);
                let open_mode = match action {
                    LinkPopupAction::OpenInNewTab if !self.is_touch_host() => {
                        ReferenceOpenMode::NewTab
                    }
                    LinkPopupAction::OpenInSplitView
                        if !self.is_touch_host()
                            && f32::from(window.viewport_size().width) >= 640.0 =>
                    {
                        ReferenceOpenMode::SplitView
                    }
                    LinkPopupAction::OpenInCenterPeek if !self.is_touch_host() => {
                        ReferenceOpenMode::CenterPeek
                    }
                    _ => return true,
                };
                let req =
                    open_doc_request_from_reference(page_id, open_mode, live_reference.as_ref());
                self.dispatch_open_doc_request(req, window, cx);
            }
            (
                LinkPopupAction::ToggleOpenMenu
                | LinkPopupAction::SwitchToViewMenu
                | LinkPopupAction::OpenInNewTab
                | LinkPopupAction::OpenInSplitView
                | LinkPopupAction::OpenInCenterPeek,
                LinkPopupTarget::Link { .. },
            ) => {}
            (LinkPopupAction::Edit, LinkPopupTarget::Link { block_id, url, .. }) => {
                self.overlays.close_link_popup(now_ms);
                if readonly {
                    return true;
                }
                let caret_off = self
                    .editor
                    .selection
                    .as_ref()
                    .filter(|s| s.focus.block_id == block_id)
                    .map(|s| s.focus.offset() as usize);
                let (live_start, live_end) = caret_off
                    .and_then(|off| {
                        live_spans
                            .iter()
                            .copied()
                            .find(|(s, e)| off >= *s && off <= *e)
                    })
                    .unwrap_or(live_spans[0]);
                self.select_document_range(
                    DocumentSelection {
                        anchor: DocPoint::new(&block_id, live_start as u64),
                        focus: DocPoint::new(&block_id, live_end as u64),
                    },
                    window,
                    cx,
                );
                if let Some(layout) = self.flow_layout() {
                    if let Some(mut fmt) = self.selection_format(&layout) {
                        fmt.marks.link = Some(url);
                        self.overlays.open_link_field(&fmt, now_ms);
                    } else if let Some(anchor_world) = bounding_rect(&self.selection_rects(&layout))
                    {
                        let fmt = super::SelectionFormat {
                            kind: SelectionFormatKind::Text,
                            anchor_world,
                            marks: super::MarkState {
                                link: Some(url),
                                ..Default::default()
                            },
                            align: None,
                            selected_text: None,
                            link_spans: None,
                            page_text: None,
                            current_turn_into_id: None,
                            can_create_table: false,
                        };
                        self.overlays
                            .open_link_field_for_block(&fmt, Some(block_id), now_ms);
                    }
                }
                cx.notify();
            }
            (
                LinkPopupAction::EditAlias,
                LinkPopupTarget::Reference {
                    block_id, title, ..
                },
            ) => {
                self.overlays.close_link_popup(now_ms);
                if readonly {
                    return true;
                }
                self.overlays
                    .open_reference_alias_prompt(block_id, anchor, title, now_ms);
                cx.notify();
            }
            (LinkPopupAction::Copy, LinkPopupTarget::Link { url, .. }) => {
                self.overlays.close_link_popup(now_ms);
                cx.write_to_clipboard(ClipboardItem::new_string(url));
                self.show_timed_context_toast(Key::EditorCommonLinkCopied.t(self.locale), cx);
                cx.notify();
            }
            (LinkPopupAction::Copy, LinkPopupTarget::Reference { page_id, .. }) => {
                self.overlays.close_link_popup(now_ms);
                let request = open_doc_request_from_reference(
                    page_id,
                    ReferenceOpenMode::ActiveView,
                    live_reference.as_ref(),
                );
                let url = self.doc_request_url(&request);
                cx.write_to_clipboard(ClipboardItem::new_string(url));
                self.show_timed_context_toast(Key::EditorCommonLinkCopied.t(self.locale), cx);
                cx.notify();
            }
            (
                LinkPopupAction::ConvertToCard | LinkPopupAction::ConvertToEmbed,
                LinkPopupTarget::Link { block_id, url, .. },
            ) => {
                self.overlays.close_link_popup(now_ms);
                if readonly {
                    return true;
                }
                let Some(clean_url) = sanitize_external_url(&url) else {
                    cx.notify();
                    return true;
                };
                let Some(snapshot) = self.snapshot.clone() else {
                    return true;
                };
                let Some((parent, slot)) = snapshot
                    .root
                    .as_ref()
                    .and_then(|root| find_parent(root, &block_id))
                else {
                    return true;
                };
                let has_children = !parent.children[slot].children.is_empty();
                let total_utf16 = doc_text.plain.encode_utf16().count();
                let spans_entire_block =
                    !has_children && live_spans.len() == 1 && live_spans[0] == (0, total_utf16);
                let link_label: String = live_spans
                    .iter()
                    .map(|&(s, e)| slice_utf16_range(&doc_text.plain, s, e))
                    .collect();
                let title_opt =
                    (!link_label.is_empty() && link_label != clean_url && link_label != url)
                        .then_some(link_label);

                let spec = if *action == LinkPopupAction::ConvertToEmbed {
                    let Some(kind) = embed_view_kind_for_url(&clean_url) else {
                        cx.notify();
                        return true;
                    };
                    BlockSpec::ExternalEmbed {
                        kind,
                        url: clean_url,
                        title: None,
                        description: None,
                        html: None,
                        caption: String::new(),
                    }
                } else if let Some(card_kind) = card_embed_kind_for_url(&clean_url) {
                    BlockSpec::ExternalEmbed {
                        kind: card_kind,
                        url: clean_url,
                        title: title_opt,
                        description: None,
                        html: None,
                        caption: String::new(),
                    }
                } else {
                    BlockSpec::Bookmark {
                        url: clean_url,
                        title: title_opt,
                        description: None,
                    }
                };
                let prop_key = self.editable_prop_for_block(&block_id);
                let parent_id = parent.id.clone();
                let new_id = self.fresh_block_id();
                let before = self.selection_snapshot();
                let now = now_ms as u64;
                if let Ok(page) = self.page_mut()
                    && let Ok(commit) = page.structural_edit(now, |page| {
                        page.add_block(
                            &new_id,
                            spec,
                            Some(&parent_id),
                            Some(slot as u64 + 1),
                            now,
                        )?;
                        if spans_entire_block {
                            page.delete_block_subtree(&parent_id, &block_id, now)?;
                        } else {
                            for (seg_start, seg_end) in &live_spans {
                                let seg_len = seg_end.saturating_sub(*seg_start) as u64;
                                if seg_len > 0 {
                                    page.format_text(
                                        &block_id,
                                        prop_key,
                                        *seg_start as u64,
                                        seg_len,
                                        TextAttributes::from([("link".to_string(), Any::Null)]),
                                        now,
                                    )?;
                                }
                            }
                        }
                        Ok(())
                    })
                {
                    if commit.is_some() {
                        if let Some(before) = before {
                            let _ = page.set_undo_selection_snapshot(before);
                        }
                        self.editor.last_typing = None;
                        self.did_edit(commit, None, window, cx);
                        self.set_block_selection(vec![new_id], false, window, cx);
                    }
                }
            }
            (
                LinkPopupAction::ConvertToCard | LinkPopupAction::ConvertToEmbed,
                LinkPopupTarget::Reference {
                    block_id,
                    utf16_offset,
                    page_id,
                    ..
                },
            ) => {
                self.overlays.close_link_popup(now_ms);
                if readonly {
                    return true;
                }
                let Some(ref_obj) = live_reference else {
                    cx.notify();
                    return true;
                };
                let (can_convert, can_embed) =
                    self.reference_conversion_flags(&block_id, &page_id, &ref_obj);
                let is_embed = *action == LinkPopupAction::ConvertToEmbed;
                if !can_convert || (is_embed && !can_embed) {
                    cx.notify();
                    return true;
                }
                let Some(snapshot) = self.snapshot.clone() else {
                    return true;
                };
                let Some((parent, slot)) = snapshot
                    .root
                    .as_ref()
                    .and_then(|root| find_parent(root, &block_id))
                else {
                    return true;
                };
                let has_children = !parent.children[slot].children.is_empty();
                let total_utf16 = doc_text.plain.encode_utf16().count();
                let spans_entire_block = !has_children && total_utf16 == 1 && utf16_offset == 0;
                let alias_title = ref_obj.get("title").and_then(|v| match v {
                    Any::String(s) if !s.is_empty() => Some(s.clone()),
                    _ => None,
                });
                let had_title_alias = is_embed && alias_title.is_some();
                let doc_title =
                    self.resolve_ref_title(&page_id, alias_title.as_deref().unwrap_or(""));
                let ref_description = ref_obj.get("description").cloned();
                let ref_params = ref_obj.get("params").cloned();

                let prop_key = self.editable_prop_for_block(&block_id);
                let parent_id = parent.id.clone();
                let new_id = self.fresh_block_id();
                let spec = if is_embed {
                    BlockSpec::EmbedSyncedDoc {
                        page_id: page_id.clone(),
                        caption: String::new(),
                    }
                } else {
                    BlockSpec::EmbedLinkedDoc {
                        page_id: page_id.clone(),
                        style: "horizontal".to_string(),
                        caption: String::new(),
                    }
                };
                let before = self.selection_snapshot();
                let now = now_ms as u64;
                if let Ok(page) = self.page_mut()
                    && let Ok(commit) = page.structural_edit(now, |page| {
                        page.add_block(
                            &new_id,
                            spec,
                            Some(&parent_id),
                            Some(slot as u64 + 1),
                            now,
                        )?;
                        if let Some(params_val) = ref_params {
                            page.set_block_prop(
                                &new_id,
                                "prop:params",
                                SessionValue::Any(params_val),
                                now,
                            )?;
                        }
                        if !is_embed {
                            if let Some(t) = alias_title {
                                page.set_block_prop(
                                    &new_id,
                                    "prop:title",
                                    SessionValue::Any(Any::String(t)),
                                    now,
                                )?;
                            }
                            if let Some(desc_val) = ref_description {
                                page.set_block_prop(
                                    &new_id,
                                    "prop:description",
                                    SessionValue::Any(desc_val),
                                    now,
                                )?;
                            }
                        }
                        if spans_entire_block {
                            page.delete_block_subtree(&parent_id, &block_id, now)?;
                        } else {
                            page.remove_text(&block_id, prop_key, utf16_offset as u64, 1, now)?;
                            if !doc_title.is_empty() {
                                page.insert_text(
                                    &block_id,
                                    prop_key,
                                    utf16_offset as u64,
                                    &doc_title,
                                    now,
                                )?;
                            }
                        }
                        Ok(())
                    })
                {
                    if commit.is_some() {
                        if let Some(before) = before {
                            let _ = page.set_undo_selection_snapshot(before);
                        }
                        self.editor.last_typing = None;
                        self.did_edit(commit, None, window, cx);
                        self.set_block_selection(vec![new_id], false, window, cx);
                        if had_title_alias {
                            let title = Key::EditorLinkedDocSwitchedToEmbedTitle.t(self.locale);
                            let notification = ui_kit::notification::Notification::info(title)
                                .message(Key::EditorLinkedDocSwitchedToEmbedMessage.t(self.locale))
                                .duration_ms(10_000.0);
                            if !self.emit_host_notice(notification, true, cx) {
                                self.show_timed_context_toast(title, cx);
                            }
                        }
                    }
                }
            }
            (LinkPopupAction::Unlink, LinkPopupTarget::Link { block_id, .. }) => {
                self.overlays.close_link_popup(now_ms);
                if readonly {
                    return true;
                }
                let prop_key = self.editable_prop_for_block(&block_id);
                let before = self.selection_snapshot();
                let now = now_ms as u64;
                let formats: Vec<FormatWrite<'_>> = live_spans
                    .iter()
                    .filter(|(start, end)| end > start)
                    .map(|&(start, end)| {
                        (
                            block_id.as_str(),
                            prop_key,
                            start as u64,
                            (end - start) as u64,
                            TextAttributes::from([("link".to_string(), Any::Null)]),
                        )
                    })
                    .collect();
                if let Ok(page) = self.page_mut()
                    && let Ok(commit) = page.format_text_and_props(&[], &formats, now)
                {
                    if commit.is_some()
                        && let Some(before) = before
                    {
                        let _ = page.set_undo_selection_snapshot(before);
                    }
                    self.editor.last_typing = None;
                    self.did_edit(commit, Some(&block_id), window, cx);
                }
            }
            (
                LinkPopupAction::Unlink,
                LinkPopupTarget::Reference {
                    block_id,
                    utf16_offset,
                    ..
                },
            ) => {
                self.overlays.close_link_popup(now_ms);
                if readonly {
                    return true;
                }
                let prop_key = self.editable_prop_for_block(&block_id);
                let before = self.selection_snapshot();
                let composing = self.editor.composing();
                let now = now_ms as u64;
                if let Ok(page) = self.page_mut()
                    && let Ok(commit) = page.structural_edit(now, |page| {
                        page.remove_text(&block_id, prop_key, utf16_offset as u64, 1, now)?;
                        Ok(())
                    })
                {
                    let resolved = if commit.is_some() && composing {
                        before
                            .as_ref()
                            .and_then(|snap| page.resolve_selection_snapshot(snap).ok().flatten())
                    } else {
                        None
                    };
                    if commit.is_some()
                        && let Some(before) = before
                    {
                        let _ = page.set_undo_selection_snapshot(before);
                    }
                    if !composing {
                        self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(
                            &block_id,
                            utf16_offset as u64,
                        )));
                    } else if let Some(selection) = resolved {
                        self.editor.selection = Some(DocumentSelection {
                            anchor: DocPoint::new(selection.anchor.0, selection.anchor.1),
                            focus: DocPoint::new(selection.focus.0, selection.focus.1),
                        });
                    }
                    self.editor.last_typing = None;
                    self.did_edit(commit, Some(&block_id), window, cx);
                }
            }
            (LinkPopupAction::Edit, LinkPopupTarget::Reference { .. })
            | (LinkPopupAction::EditAlias, LinkPopupTarget::Link { .. }) => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::session::PageDocSession;

    use crate::{
        HOME_PAGE_ID, PlaygroundTheme,
        overlays::{ActiveSelection, tests::open, view_link_popup::matching_link_subranges},
    };

    use super::{Any, ClipboardItem, LinkPopupAction, OverlayEvent, TextAttributes};

    #[test]
    fn link_popup_unlink_reuses_snapshot_and_restores_link_and_selection_in_one_step() {
        use std::sync::Arc;

        const BLOCK: &str = "showcase-intro";
        const URL: &str = "https://affine.pro";

        let session = open(1280, 800, PlaygroundTheme::Light);
        for bold in [false, true] {
            let mut state = crate::seed_showcase_doc().unwrap();
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            let (text, _) = page.read_editable_text(BLOCK).unwrap();
            let byte = text.plain.find("links").unwrap();
            let start = text.plain[..byte].encode_utf16().count();
            if bold {
                page.format_text_untracked(
                    BLOCK,
                    "prop:text",
                    (start + 1) as u64,
                    2,
                    TextAttributes::from([("bold".into(), Any::True)]),
                )
                .unwrap();
            }
            page.clear_undo_history().unwrap();
            let mut expected = PageDocSession::new(HOME_PAGE_ID, 4242).unwrap();
            expected
                .apply_remote_update_v1(&page.encode_update_v1().unwrap())
                .unwrap();
            expected
                .structural_edit(0, |page| {
                    page.format_text(
                        BLOCK,
                        "prop:text",
                        start as u64,
                        5,
                        TextAttributes::from([("link".into(), Any::Null)]),
                        0,
                    )?;
                    Ok(())
                })
                .unwrap();
            let unlinked = expected.read_page_snapshot().unwrap();

            session.view(|view, cx| view.set_document(state, cx));
            session.frame();
            session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                BLOCK,
                start + 1,
            ))));
            assert!(session.settle().elements.contains_key("overlay.link_popup"));

            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        let page = view.page().unwrap();
                        let before = page.read_page_snapshot().unwrap();
                        let (text, _) = page.read_editable_text(BLOCK).unwrap();
                        assert_eq!(
                            matching_link_subranges(&text, start, start + 5, URL),
                            [(start, start + 5)]
                        );
                        let caret = view.document_selection().cloned();
                        let ptr = Arc::as_ptr(&view.shared_page_snapshot().unwrap());
                        assert!(!page.has_validation_shadow());

                        view.dispatch_overlay(
                            OverlayEvent::LinkPopupAction(LinkPopupAction::Unlink),
                            window,
                            cx,
                        );

                        assert!(view.overlays.link_popup().is_none());
                        assert!(!view.page().unwrap().has_validation_shadow());
                        let snapshot = view.shared_page_snapshot().unwrap();
                        assert_eq!(Arc::as_ptr(&snapshot), ptr);
                        assert_eq!(*snapshot, unlinked);
                        drop(snapshot);
                        assert_eq!(view.document_selection(), caret.as_ref());
                        view.history(false, window, cx).unwrap();
                        assert_eq!(*view.shared_page_snapshot().unwrap(), before);
                        assert_eq!(view.document_selection(), caret.as_ref());
                        assert!(!view.page().unwrap().can_undo());
                        view.history(true, window, cx).unwrap();
                        assert_eq!(*view.shared_page_snapshot().unwrap(), unlinked);
                        assert_eq!(view.document_selection(), caret.as_ref());
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn link_popup_actions_close_after_remote_deletion_or_replacement() {
        const BLOCK: &str = "showcase-intro";
        const CLIPBOARD: &str = "Previous clipboard text";

        let session = open(1280, 800, PlaygroundTheme::Light);
        for delete in [true, false] {
            for action in [
                LinkPopupAction::Open,
                LinkPopupAction::Copy,
                LinkPopupAction::Edit,
                LinkPopupAction::Unlink,
            ] {
                let (initial, start) = session.view(|view, cx| {
                    view.set_document(crate::seed_showcase_doc().unwrap(), cx);
                    cx.write_to_clipboard(ClipboardItem::new_string(CLIPBOARD.into()));
                    let page = view.page().unwrap();
                    let (text, _) = page.read_editable_text(BLOCK).unwrap();
                    let byte = text.plain.find("links").unwrap();
                    let start = text.plain[..byte].encode_utf16().count();
                    (page.encode_update_v1().unwrap(), start)
                });
                session.frame();
                session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                    BLOCK,
                    start + 1,
                ))));
                assert!(session.settle().elements.contains_key("overlay.link_popup"));

                let mut peer = PageDocSession::new(HOME_PAGE_ID, 4242).unwrap();
                peer.apply_remote_update_v1(&initial).unwrap();
                let before = peer.encode_state_vector_v1().unwrap();
                if delete {
                    peer.delete_block_subtree("showcase-note", BLOCK, 1)
                        .unwrap();
                } else {
                    peer.format_text(
                        BLOCK,
                        "prop:text",
                        start as u64,
                        5,
                        TextAttributes::from([(
                            "link".into(),
                            Any::String("https://example.test/new".into()),
                        )]),
                        1,
                    )
                    .unwrap();
                }
                let update = peer.encode_diff_v1(&before).unwrap();
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |view, window, cx| {
                            view.edit_document(cx, |state| {
                                state
                                    .workspace
                                    .page_mut(HOME_PAGE_ID)
                                    .unwrap()
                                    .apply_remote_update_v1(&update)
                                    .unwrap();
                            });
                            assert!(view.overlays.link_popup().is_some());
                            let after_remote = view.page().unwrap().encode_update_v1().unwrap();

                            view.dispatch_overlay(
                                OverlayEvent::LinkPopupAction(action),
                                window,
                                cx,
                            );
                            assert!(view.overlays.link_popup().is_none());
                            assert!(view.overlays.link_field().is_none());
                            assert!(view.last_opened_link_url.is_none());
                            assert_eq!(
                                cx.read_from_clipboard()
                                    .and_then(|item| item.text())
                                    .as_deref(),
                                Some(CLIPBOARD)
                            );
                            let page = view.page().unwrap();
                            assert_eq!(page.encode_update_v1().unwrap(), after_remote);
                            assert_eq!(page.read_editable_text(BLOCK).is_err(), delete);
                        })
                        .unwrap();
                });
            }
        }
    }
}
