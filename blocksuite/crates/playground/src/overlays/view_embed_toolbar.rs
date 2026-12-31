//! PlaygroundView glue for the `overlay.embed_toolbar` actions on linked-doc, synced-doc,
//! external embed, and Page-mode `affine:surface-ref` blocks, including the `Inline` / `Card` /
//! `Embed` view conversions, and for the blob actions of `overlay.attachment_toolbar`
//! (`Replace`, `Reload`).

use blocksuite_editor::block_flow::{FlowKind, FlowLayout};
use blocksuite_editor::clipboard::sanitize::sanitize_url;
use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode},
    schema::{BlockSpec, ParagraphType},
};
use ui::{Context, Window};
use y_octo::{Any, SessionValue, TextAttributes};

use crate::{PlaygroundView, directory::surface_ref_owner, edgeless::paste_convert::json_to_any};

use super::{
    BlockMenuAction, DocEdit, EmbedToolbarAction, OpenDocRequest, OverlayEvent, ReferenceOpenMode,
    find_parent,
};

/// The block that replaces an embed block when its view changes.
struct ViewConversion {
    spec: BlockSpec,
    /// Properties that `spec` does not carry, written after the block is added.
    props: Vec<(&'static str, Any)>,
    /// Inline mark that covers the whole text of a paragraph target.
    mark: Option<(&'static str, Any)>,
}

/// The conversion `action` applies to `node`, or `None` when the block does not support it.
fn view_conversion(node: &BlockNode, action: EmbedToolbarAction) -> Option<ViewConversion> {
    let params = node.props.get("prop:params").map(json_to_any);
    let doc_props = || -> Vec<(&'static str, Any)> {
        params.iter().map(|p| ("prop:params", p.clone())).collect()
    };
    match (&node.content, action) {
        (
            BlockContent::EmbedLinkedDoc {
                page_id, caption, ..
            },
            EmbedToolbarAction::ConvertToEmbed,
        ) => Some(ViewConversion {
            spec: BlockSpec::EmbedSyncedDoc {
                page_id: page_id.clone(),
                caption: caption.clone(),
            },
            props: doc_props(),
            mark: None,
        }),
        (BlockContent::EmbedSyncedDoc { page_id, caption }, EmbedToolbarAction::ConvertToCard) => {
            Some(ViewConversion {
                spec: BlockSpec::EmbedLinkedDoc {
                    page_id: page_id.clone(),
                    style: "horizontal".to_string(),
                    caption: caption.clone(),
                },
                props: doc_props(),
                mark: None,
            })
        }
        (
            BlockContent::EmbedLinkedDoc { page_id, .. }
            | BlockContent::EmbedSyncedDoc { page_id, .. },
            EmbedToolbarAction::ConvertToInline,
        ) => {
            let mut reference = vec![
                ("type".to_string(), Any::String("LinkedPage".to_string())),
                ("pageId".to_string(), Any::String(page_id.clone())),
            ];
            reference.extend(params.map(|p| ("params".to_string(), p)));
            Some(ViewConversion {
                spec: BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: " ".to_string(),
                },
                props: Vec::new(),
                mark: Some((
                    "reference",
                    Any::Object(Box::new(reference.into_iter().collect())),
                )),
            })
        }
        (
            BlockContent::ExternalEmbed {
                url,
                title,
                description,
                caption,
                ..
            },
            EmbedToolbarAction::ConvertToCard | EmbedToolbarAction::ConvertToInline,
        ) => {
            let url = sanitize_url(url).filter(|u| !u.starts_with('#'))?;
            if action == EmbedToolbarAction::ConvertToCard {
                return Some(ViewConversion {
                    spec: BlockSpec::Bookmark {
                        url,
                        title: title.clone(),
                        description: description.clone(),
                    },
                    props: (!caption.is_empty())
                        .then(|| ("prop:caption", Any::String(caption.clone())))
                        .into_iter()
                        .collect(),
                    mark: None,
                });
            }
            let label = title
                .clone()
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| url.clone());
            Some(ViewConversion {
                spec: BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: label,
                },
                props: Vec::new(),
                mark: Some(("link", Any::String(url))),
            })
        }
        _ => None,
    }
}

impl PlaygroundView {
    /// The `affine:surface-ref` block whose toolbar shows: the single selected one, else the
    /// one under a desktop pointer for `500 ms`.
    pub(super) fn shown_surface_ref_block_id<'a>(&self, layout: &'a FlowLayout) -> Option<&'a str> {
        let selected = (self.editor.selection.is_none() && self.editor.block_selection.len() == 1)
            .then(|| self.editor.block_selection[0].clone());
        selected
            .or_else(|| self.overlays.surface_ref_hover.active_target().cloned())
            .and_then(|id| layout.block(&id))
            .filter(|b| matches!(b.body.kind, FlowKind::SurfaceRef))
            .map(|b| b.block_id.as_str())
    }

    /// The request that opens the whiteboard element of a surface reference in Edgeless, in the
    /// document that holds it (`surface-ref-block.ts` `open`): the element goes in `elementIds`.
    /// `None` when no document holds the element.
    fn surface_ref_open_request(
        &self,
        reference: &str,
        open_mode: ReferenceOpenMode,
    ) -> Option<OpenDocRequest> {
        let snapshot = self.snapshot.as_deref()?;
        let owner = surface_ref_owner(snapshot, Some(self.doc_directory()), reference)?;
        Some(OpenDocRequest {
            doc_id: owner.doc_id.clone(),
            mode: Some(crate::directory::EditorDocMode::Edgeless),
            block_ids: Vec::new(),
            element_ids: vec![reference.to_string()],
            open_mode,
        })
    }

    /// `Copy original link` (AFFiNE `copy-link-to-surface-ref`): the Edgeless link of this
    /// document with the target in `blockIds` when it is a block, else in `elementIds`. `None`
    /// when no document holds the target.
    fn surface_ref_original_link(&self, reference: &str) -> Option<String> {
        let snapshot = self.snapshot.as_deref()?;
        let owner = surface_ref_owner(snapshot, Some(self.doc_directory()), reference)?;
        let ids = vec![reference.to_string()];
        let (block_ids, element_ids) = if owner.block(reference).is_some() {
            (ids, Vec::new())
        } else {
            (Vec::new(), ids)
        };
        Some(self.workspace_link_url(&snapshot.doc_id, Some("edgeless"), &block_ids, &element_ids))
    }

    fn run_surface_ref_toolbar_action(
        &mut self,
        reference: &str,
        action: EmbedToolbarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open_mode = match action {
            EmbedToolbarAction::Open => ReferenceOpenMode::ActiveView,
            EmbedToolbarAction::OpenInNewTab => ReferenceOpenMode::NewTab,
            EmbedToolbarAction::OpenInSplitView => ReferenceOpenMode::SplitView,
            EmbedToolbarAction::OpenInCenterPeek => ReferenceOpenMode::CenterPeek,
            EmbedToolbarAction::CopyOriginalLink => {
                self.overlays.close_block_submenu();
                if let Some(url) = self.surface_ref_original_link(reference) {
                    cx.write_to_clipboard(ui::ClipboardItem::new_string(url));
                    self.show_timed_context_toast(
                        Key::EditorCommonCopiedLinkToClipboard.t(self.locale),
                        cx,
                    );
                }
                cx.notify();
                return;
            }
            _ => return,
        };
        self.overlays.close_block_submenu();
        let Some(req) = self.surface_ref_open_request(reference, open_mode) else {
            return;
        };
        let local = self.page_id.as_deref() == Some(req.doc_id.as_str());
        if self.has_open_doc_handler() || !local {
            self.dispatch_open_doc_request(req, window, cx);
        } else if open_mode == ReferenceOpenMode::ActiveView {
            // Without a host shell, `Open in edgeless` switches this view to the whiteboard and
            // selects the element.
            self.dispatch_overlay_event(
                OverlayEvent::JumpToSurfaceRef {
                    reference: reference.to_string(),
                },
                window,
                cx,
            );
            self.edgeless_set_selection([reference.to_string()], cx);
        }
    }

    pub(in crate::overlays) fn copy_media_block_markdown(
        &mut self,
        block_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.overlays.close_block_submenu();
        let slice = self.slice_for_block_ids(&[block_id.to_owned()]);
        self.copy_markdown(slice, cx);
        cx.notify();
    }

    pub(in crate::overlays) fn copy_media_block_link(
        &mut self,
        block_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.overlays.close_block_submenu();
        self.copy_page_block_link(&[block_id.to_owned()], cx);
        cx.notify();
    }

    pub(super) fn open_media_card_alias(&mut self, block_id: &str, cx: &mut Context<Self>) {
        if self.page_readonly
            || (self.mode == crate::PlaygroundMode::Edgeless && self.edgeless_readonly)
        {
            return;
        }
        let Some(node) = self.page_snapshot().and_then(|page| page.block(block_id)) else {
            return;
        };
        let stored_value = |key| {
            node.props
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        let stored = (stored_value("prop:title"), stored_value("prop:description"));
        let linked_doc = if let BlockContent::EmbedLinkedDoc { page_id, .. } = &node.content {
            Some(page_id.as_str())
        } else {
            None
        };
        let preview = linked_doc.and_then(|id| {
            self.doc_directory()
                .doc_preview(&crate::directory::EditorDocId::from(id))
        });
        let title = stored
            .0
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| preview.as_ref().map(|preview| preview.title.clone()))
            .unwrap_or_default();
        let description = stored
            .1
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| preview.map(|preview| preview.snippet))
            .unwrap_or_default();
        let is_linked_doc = linked_doc.is_some();
        let now = self.now_ms(cx);
        self.overlays.close_block_submenu();
        self.overlays.open_card_alias_prompt(
            block_id.to_owned(),
            (title, description),
            stored,
            is_linked_doc,
            now,
        );
        cx.notify();
    }

    pub(crate) fn set_media_card_alias(
        &mut self,
        block_id: &str,
        title: Option<String>,
        description: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult {
        if self.page_readonly
            || (self.mode == crate::PlaygroundMode::Edgeless && self.edgeless_readonly)
            || !self
                .page_snapshot()
                .and_then(|page| page.block(block_id))
                .is_some_and(|block| {
                    matches!(
                        block.content,
                        BlockContent::Bookmark { .. }
                            | BlockContent::EmbedLinkedDoc { .. }
                            | BlockContent::ExternalEmbed { .. }
                    )
                })
        {
            return Ok(());
        }
        let is_reset = title.is_none() && description.is_none();
        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let commit = page.structural_edit(now, |page| {
            for (key, value) in [("prop:title", title), ("prop:description", description)] {
                page.set_block_prop(
                    block_id,
                    key,
                    SessionValue::Any(value.map_or(Any::Null, Any::String)),
                    now,
                )?;
            }
            Ok(())
        })?;
        let has_commit = commit.is_some();
        if has_commit && let Some(before) = before {
            page.set_undo_selection_snapshot(before)?;
        }
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        self.editor.reveal = false;
        if has_commit && is_reset {
            let title = Key::EditorLinkedDocClearedAliasesTitle.t(self.locale);
            let notification = ui_kit::notification::Notification::info(title)
                .message(Key::EditorLinkedDocClearedAliasesMessage.t(self.locale))
                .duration_ms(10_000.0);
            if !self.emit_host_notice(notification, true, cx) {
                self.show_timed_context_toast(title, cx);
            }
        }
        Ok(())
    }

    pub(crate) fn copy_media_card_link(&mut self, node: &BlockNode, cx: &mut Context<Self>) {
        let url = match &node.content {
            BlockContent::EmbedLinkedDoc { page_id, .. }
            | BlockContent::EmbedSyncedDoc { page_id, .. }
                if !page_id.is_empty() =>
            {
                self.doc_request_url(&super::open_doc_request_from_json_params(
                    page_id.clone(),
                    ReferenceOpenMode::ActiveView,
                    node.props.get("prop:params"),
                ))
            }
            BlockContent::Bookmark { url, .. } | BlockContent::ExternalEmbed { url, .. }
                if !url.is_empty() =>
            {
                url.clone()
            }
            _ => return,
        };
        cx.write_to_clipboard(ui::ClipboardItem::new_string(url));
        self.show_timed_context_toast(Key::EditorCommonCopiedLinkToClipboard.t(self.locale), cx);
        cx.notify();
    }

    pub(super) fn run_embed_toolbar_action(
        &mut self,
        block_id: &str,
        action: EmbedToolbarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.block(block_id))
            .cloned()
        else {
            return;
        };
        if let BlockContent::SurfaceRef { reference, .. } = &node.content
            && matches!(
                action,
                EmbedToolbarAction::Open
                    | EmbedToolbarAction::OpenInNewTab
                    | EmbedToolbarAction::OpenInSplitView
                    | EmbedToolbarAction::OpenInCenterPeek
                    | EmbedToolbarAction::CopyOriginalLink
            )
        {
            self.run_surface_ref_toolbar_action(reference, action, window, cx);
            return;
        }
        match action {
            EmbedToolbarAction::CopyOriginalLink => {}
            EmbedToolbarAction::Edit => self.open_media_card_alias(block_id, cx),
            EmbedToolbarAction::CopyAsMarkdown => self.copy_media_block_markdown(block_id, cx),
            EmbedToolbarAction::CopyLinkToBlock => self.copy_media_block_link(block_id, cx),
            EmbedToolbarAction::CopyLink => self.copy_media_card_link(&node, cx),
            EmbedToolbarAction::ToggleOpenMenu => {
                self.overlays.toggle_embed_open_menu(block_id);
                cx.notify();
            }
            EmbedToolbarAction::OpenViewMenu => {
                self.overlays.open_embed_view_menu(block_id);
                cx.notify();
            }
            EmbedToolbarAction::Open => match &node.content {
                BlockContent::EmbedLinkedDoc { page_id, .. }
                | BlockContent::EmbedSyncedDoc { page_id, .. } => {
                    self.overlays.close_block_submenu();
                    let req = super::open_doc_request_from_json_params(
                        page_id.clone(),
                        super::ReferenceOpenMode::ActiveView,
                        node.props.get("prop:params"),
                    );
                    self.dispatch_open_doc_request(req, window, cx);
                }
                BlockContent::ExternalEmbed { url, .. } => {
                    if let Some(clean) = sanitize_url(url).filter(|u| !u.starts_with('#')) {
                        self.last_opened_link_url = Some(clean.clone());
                        cx.open_url(&clean);
                        cx.notify();
                    }
                }
                _ => {}
            },
            EmbedToolbarAction::OpenInNewTab
            | EmbedToolbarAction::OpenInSplitView
            | EmbedToolbarAction::OpenInCenterPeek => {
                let open_mode = match action {
                    EmbedToolbarAction::OpenInNewTab => {
                        if self.is_touch_host() {
                            return;
                        }
                        super::ReferenceOpenMode::NewTab
                    }
                    EmbedToolbarAction::OpenInSplitView => {
                        if self.is_touch_host() || f32::from(window.viewport_size().width) < 640.0 {
                            return;
                        }
                        super::ReferenceOpenMode::SplitView
                    }
                    EmbedToolbarAction::OpenInCenterPeek => {
                        if self.is_touch_host() {
                            return;
                        }
                        super::ReferenceOpenMode::CenterPeek
                    }
                    _ => return,
                };
                if let BlockContent::EmbedLinkedDoc { page_id, .. }
                | BlockContent::EmbedSyncedDoc { page_id, .. } = &node.content
                {
                    self.overlays.close_block_submenu();
                    let req = super::open_doc_request_from_json_params(
                        page_id.clone(),
                        open_mode,
                        node.props.get("prop:params"),
                    );
                    self.dispatch_open_doc_request(req, window, cx);
                }
            }
            EmbedToolbarAction::Caption => {
                if !self.active_mode_readonly() {
                    self.dispatch_overlay_event(
                        OverlayEvent::EditCaption {
                            block_id: block_id.to_string(),
                        },
                        window,
                        cx,
                    );
                }
            }
            EmbedToolbarAction::SetStyle(style) => {
                if self.active_mode_readonly() {
                    return;
                }
                let _ = self.run_overlay_edit(
                    DocEdit::SetProp {
                        block_id: block_id.to_string(),
                        key: "prop:style",
                        value: Any::String(style.wire_value().to_string()),
                    },
                    window,
                    cx,
                );
            }
            EmbedToolbarAction::Reload => {
                self.reload_link_preview_block(block_id, cx);
            }
            EmbedToolbarAction::Copy => {
                let _ = self.execute_block_menu_action(block_id, BlockMenuAction::Copy, window, cx);
            }
            EmbedToolbarAction::Duplicate => {
                let _ = self.execute_block_menu_action(
                    block_id,
                    BlockMenuAction::Duplicate,
                    window,
                    cx,
                );
            }
            EmbedToolbarAction::Delete => {
                let _ =
                    self.execute_block_menu_action(block_id, BlockMenuAction::Delete, window, cx);
            }
            EmbedToolbarAction::ConvertToInline
            | EmbedToolbarAction::ConvertToCard
            | EmbedToolbarAction::ConvertToEmbed => {
                if !self.active_mode_readonly()
                    && let Some(conversion) = view_conversion(&node, action)
                {
                    self.replace_embed_block(block_id, conversion, window, cx);
                }
            }
        }
    }

    /// Replace `block_id` with the block of `conversion` at the same place in one undo step,
    /// and select the new block.
    fn replace_embed_block(
        &mut self,
        block_id: &str,
        conversion: ViewConversion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((parent_id, slot)) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.root.as_ref())
            .and_then(|root| find_parent(root, block_id))
            .map(|(parent, slot)| (parent.id.clone(), slot as u64))
        else {
            return;
        };
        let fresh = self.fresh_block_id();
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let Ok(page) = self.page_mut() else {
            return;
        };
        let ViewConversion { spec, props, mark } = conversion;
        let text_len = match &spec {
            BlockSpec::Paragraph { text, .. } => text.encode_utf16().count() as u64,
            _ => 0,
        };
        let result = page.structural_edit(now, |page| {
            page.add_block(&fresh, spec, Some(&parent_id), Some(slot + 1), now)?;
            for (key, value) in props {
                page.set_block_prop(&fresh, key, SessionValue::Any(value), now)?;
            }
            if let Some((name, value)) = mark {
                page.format_text(
                    &fresh,
                    "prop:text",
                    0,
                    text_len,
                    TextAttributes::from([(name.to_string(), value)]),
                    now,
                )?;
            }
            page.delete_block_subtree(&parent_id, block_id, now)?;
            Ok(())
        });
        let commit = match result {
            Ok(commit) => commit,
            Err(error) => {
                eprintln!("embed view conversion: {error}");
                return;
            }
        };
        if commit.is_none() {
            return;
        }
        if let Some(before) = before {
            let _ = page.set_undo_selection_snapshot(before);
        }
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        self.set_block_selection(vec![fresh], false, window, cx);
    }
}

impl PlaygroundView {
    /// Point attachment `block_id` at a picked file (BlockSuite `AttachmentBlockComponent.replace`):
    /// name, size, type, and blob change in one undo step, and an embedded view stays embedded
    /// only when the new file has one too.
    pub(super) fn replace_attachment_blob(
        &mut self,
        block_id: &str,
        spec: BlockSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult {
        if self.active_mode_readonly() {
            return Ok(());
        }
        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = page.structural_edit(now, |page| {
            Self::write_attachment_replacement(page, block_id, spec, now)
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        page.stop_capturing()?;
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        if self.mode == crate::PlaygroundMode::Page {
            self.set_block_selection(vec![block_id.to_string()], false, window, cx);
        }
        Ok(())
    }

    pub(crate) fn can_reload_attachment(&self, block_id: &str) -> bool {
        self.page_snapshot()
            .and_then(|page| page.block(block_id))
            .is_some_and(|node| {
                matches!(&node.content, BlockContent::Attachment { source_id, embed, .. }
                    if !source_id.is_empty()
                        && (self.room.is_some() || (*embed && self.has_blob_bytes(source_id))))
            })
    }

    /// Load the blob of attachment `block_id` again (BlockSuite `AttachmentBlockComponent.reload`):
    /// an embedded PDF renders its card again, and other attachments can be fetched from
    /// the room now instead of after its retry backoff.
    pub(crate) fn reload_attachment(&mut self, block_id: &str, cx: &mut Context<Self>) {
        let Some(BlockContent::Attachment {
            source_id, embed, ..
        }) = self
            .page_snapshot()
            .and_then(|page| page.block(block_id))
            .map(|node| node.content.clone())
        else {
            return;
        };
        if !self.can_reload_attachment(block_id) {
            return;
        }
        if self.is_embedded_audio_attachment(block_id) {
            self.reload_audio_block(block_id, cx);
            return;
        }
        if embed && self.has_blob_bytes(&source_id) {
            self.reload_pdf_preview(block_id, &source_id);
        } else if let Some(room) = self.room.as_ref() {
            let now = self.now_ms(cx) as u64;
            let fetch = self.blob_fetches.entry(source_id.clone()).or_default();
            fetch.misses = 0;
            fetch.next_retry_ms = now;
            if !fetch.in_flight {
                fetch.in_flight = true;
                room.link
                    .send(crate::room_client::RoomCommand::FetchBlob(source_id));
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, time::Duration};

    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use ui::{
        MouseMoveEvent, Pixels, PlatformInput, Point, TouchEvent, TouchId, TouchPhase, point, px,
    };

    use crate::{
        HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions,
        block_flow::FormFactor,
        overlays::{
            OpenDocRequest, OverlayEvent, ReferenceOpenMode,
            tests::{Session, element, open_with_options},
        },
        room_client::DocState,
    };

    const OPEN: &str = "overlay.embed_toolbar.open";

    /// A page with a frame on the canvas and a Page surface reference to it.
    fn surface_ref_page(width: u32, height: u32, form_factor: FormFactor) -> Session {
        let session = open_with_options(
            width,
            height,
            PlaygroundOptions {
                form_factor,
                ..PlaygroundOptions::default()
            },
        );
        let mut state = DocState::new("surface-ref", 95).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Board notes", 1)
            .unwrap();
        let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        for (id, parent, spec) in [
            (
                "root",
                None,
                BlockSpec::Page {
                    title: "Board notes".into(),
                },
            ),
            ("surface", Some("root"), BlockSpec::Surface),
            (
                "frame-a",
                Some("surface"),
                BlockSpec::Frame {
                    title: "Plan".into(),
                    xywh: Some("[0,0,400,300]".into()),
                    presentation_index: Some("a0".into()),
                },
            ),
            (
                "note",
                Some("root"),
                BlockSpec::Note {
                    xywh: Some("[0,400,800,600]".into()),
                },
            ),
            (
                "intro",
                Some("note"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Intro".into(),
                },
            ),
            (
                "sr",
                Some("note"),
                BlockSpec::SurfaceRef {
                    reference: "frame-a".into(),
                    ref_flavour: "affine:frame".into(),
                    caption: String::new(),
                },
            ),
        ] {
            page.add_block(id, spec, parent, None, 2).unwrap();
        }
        session.view(|view, cx| view.set_document(state, cx));
        session.settle();
        session
    }

    fn center(session: &Session, id: &str) -> Point<Pixels> {
        let bounds = element(&session.frame(), id).bounds;
        point(
            px(bounds.x + bounds.width * 0.5),
            px(bounds.y + bounds.height * 0.5),
        )
    }

    fn move_to(session: &Session, position: Point<Pixels>) {
        session
            .headless
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..Default::default()
            }));
        session.platform.run_until_parked();
        session.frame();
    }

    fn evidence(session: &Session, file: &str) {
        let Some(dir) = std::env::var_os("DESKTOP_REFERENCE_EVIDENCE") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = session.app.update(|cx| {
            session
                .window
                .update(cx, |_, window, _| window.render_to_image().unwrap())
                .unwrap()
        });
        image.save(dir.join(file)).unwrap();
    }

    fn wait(session: &Session, ms: u64) {
        session.platform.advance_clock(Duration::from_millis(ms));
        session.platform.run_until_parked();
    }

    fn opened_frame_in_edgeless(session: &Session) {
        session.settle();
        session.view(|view, _| {
            assert_eq!(view.mode, PlaygroundMode::Edgeless);
            assert_eq!(
                view.edgeless_selection(),
                &BTreeSet::from(["frame-a".to_string()])
            );
        });
    }

    #[test]
    fn surface_ref_toolbar_without_target_keeps_copy_caption_and_delete() {
        let session = surface_ref_page(1280, 800, FormFactor::Desktop);
        session.view(|view, cx| {
            view.edit_document(cx, |doc| {
                let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
                page.delete_block_subtree("surface", "frame-a", 3).unwrap();
            });
        });
        session.overlay(OverlayEvent::SelectBlock("sr".into()));
        let frame = session.settle();
        for id in ["copy", "caption", "more"] {
            assert!(
                frame
                    .elements
                    .contains_key(&format!("overlay.embed_toolbar.{id}"))
            );
        }
        for id in ["title", "open"] {
            assert!(
                !frame
                    .elements
                    .contains_key(&format!("overlay.embed_toolbar.{id}"))
            );
        }
        session.click(&frame, "overlay.embed_toolbar.more");
        session.settle();
        evidence(&session, "surface-ref-missing-target-menu.png");
        let menu = session.settle();
        assert!(
            !menu
                .elements
                .contains_key("overlay.embed_toolbar.more.copy_link")
        );
        session.click(&menu, "overlay.embed_toolbar.more.delete");
        session.view(|view, _| {
            assert!(view.page_snapshot().unwrap().block("sr").is_none());
        });
    }

    #[test]
    fn read_only_click_selects_surface_ref_and_stays_on_the_page_without_writes() {
        let session = surface_ref_page(1280, 800, FormFactor::Desktop);
        session.view(|view, cx| view.set_page_readonly(true, cx));
        let before = session.written();
        session.click(&session.settle(), "page.block.sr");
        session.settle();
        session.view(|view, _| {
            assert_eq!(view.mode, PlaygroundMode::Page);
            assert_eq!(view.editor.block_selection, ["sr"]);
        });
        assert_eq!(session.written(), before);
    }

    #[test]
    fn touch_tap_selects_surface_ref_and_opens_its_frame_in_edgeless() {
        let session = surface_ref_page(390, 844, FormFactor::Phone);
        let tap = |position: Point<Pixels>| {
            for phase in [TouchPhase::Started, TouchPhase::Ended] {
                session
                    .headless
                    .dispatch_input(PlatformInput::Touch(TouchEvent {
                        id: TouchId(1),
                        phase,
                        position,
                        ..TouchEvent::default()
                    }));
                session.platform.run_until_parked();
            }
            session.settle()
        };
        let frame = tap(center(&session, "page.block.sr"));
        session.view(|view, _| assert_eq!(view.editor.block_selection, ["sr"]));
        let open = element(&frame, OPEN).bounds;
        evidence(&session, "surface-ref-touch-390x844.png");
        assert!(open.width >= 44.0 && open.height >= 44.0, "{open:?}");
        tap(center(&session, OPEN));
        opened_frame_in_edgeless(&session);
    }

    #[test]
    fn desktop_hover_shows_surface_ref_toolbar_and_keeps_it_across_the_bridge() {
        let session = surface_ref_page(1280, 800, FormFactor::Desktop);
        let card = center(&session, "page.block.sr");
        let away = point(px(20.0), px(780.0));
        let shown = |session: &Session| session.frame().elements.contains_key(OPEN);

        move_to(&session, card);
        wait(&session, 499);
        assert!(!shown(&session), "the toolbar waits 500 ms");
        wait(&session, 1);
        assert!(shown(&session), "the toolbar shows after 500 ms");
        evidence(&session, "surface-ref-hover-toolbar.png");
        session.view(|view, _| assert!(view.editor.block_selection.is_empty()));

        move_to(&session, away);
        wait(&session, 250);
        assert!(!shown(&session), "leaving the card hides the toolbar");

        move_to(&session, card);
        wait(&session, 500);
        let open = center(&session, OPEN);
        move_to(&session, open);
        wait(&session, 300);
        assert!(
            shown(&session),
            "the toolbar keeps showing under the pointer"
        );
        session.headless.simulate_click(open);
        session.platform.run_until_parked();
        opened_frame_in_edgeless(&session);
    }

    #[test]
    fn hover_toolbar_stays_while_the_pointer_crosses_the_bridge_to_more_and_deletes() {
        let session = surface_ref_page(1280, 800, FormFactor::Desktop);
        let card = element(&session.frame(), "page.block.sr").bounds;
        move_to(
            &session,
            point(px(card.x + card.width * 0.5), px(card.y + 4.0)),
        );
        wait(&session, 500);
        let more = center(&session, "overlay.embed_toolbar.more");
        let (x, top) = (f32::from(more.x), f32::from(more.y).ceil() as i32);
        for y in (top..=(card.y + 4.0) as i32).rev() {
            move_to(&session, point(px(x), px(y as f32)));
            let frame = session.frame();
            assert!(
                frame.elements.contains_key("overlay.embed_toolbar.more"),
                "the toolbar hides at y = {y}"
            );
        }
        let frame = session.frame();
        session.click(&frame, "overlay.embed_toolbar.more");
        let menu = session.frame();
        assert!(
            menu.elements
                .contains_key("overlay.embed_toolbar.more_menu")
        );
        move_to(
            &session,
            center(&session, "overlay.embed_toolbar.more.delete"),
        );
        session.click(&session.frame(), "overlay.embed_toolbar.more.delete");
        session.view(|view, _| {
            assert!(view.page_snapshot().unwrap().block("sr").is_none());
        });
    }

    #[test]
    fn surface_ref_desktop_toolbar_gap_closes_submenu_and_clamps_on_scroll_and_narrow_width() {
        let session = surface_ref_page(1280, 800, FormFactor::Desktop);
        session.overlay(OverlayEvent::SelectBlock("sr".into()));
        let frame = session.settle();
        let card = element(&frame, "page.block.sr").bounds;
        let bar = element(&frame, "overlay.embed_toolbar").bounds;
        let title = element(&frame, "overlay.embed_toolbar.title").bounds;
        let open = element(&frame, OPEN).bounds;
        // Toolbar sits cleanly 8px inside top/left/right card bounds.
        assert!(
            (bar.y - (card.y + 8.0)).abs() <= 1.0,
            "bar={bar:?} card={card:?}"
        );
        assert!(
            (bar.x - (card.x + 8.0)).abs() <= 1.0,
            "bar={bar:?} card={card:?}"
        );
        assert!(
            title.x + title.width + 8.0 < open.x,
            "title={title:?} open={open:?}"
        );

        // Open More menu, then click the transparent gap between title and actions pills to dismiss it.
        session.click(&frame, "overlay.embed_toolbar.more");
        let with_menu = session.settle();
        assert!(
            with_menu
                .elements
                .contains_key("overlay.embed_toolbar.more_menu")
        );
        let gap_x = (title.x + title.width + open.x) * 0.5;
        let gap_y = bar.y + bar.height * 0.5;
        session.headless.simulate_click(point(px(gap_x), px(gap_y)));
        session.platform.run_until_parked();
        let after_gap_click = session.settle();
        assert!(
            !after_gap_click
                .elements
                .contains_key("overlay.embed_toolbar.more_menu"),
            "clicking transparent spacer between title and actions pills must dismiss submenu"
        );

        // Narrow desktop viewports omit or clamp the title pill so More never overflows the bar.
        for (vp_w, expect_title) in [(160, false), (260, true)] {
            let narrow = surface_ref_page(vp_w, 800, FormFactor::Desktop);
            narrow.overlay(OverlayEvent::SelectBlock("sr".into()));
            let narrow_frame = narrow.settle();
            let narrow_bar = element(&narrow_frame, "overlay.embed_toolbar").bounds;
            let narrow_more = element(&narrow_frame, "overlay.embed_toolbar.more").bounds;
            assert!(
                narrow_more.x + narrow_more.width <= narrow_bar.x + narrow_bar.width + 0.5,
                "vp_w={vp_w}: more ({narrow_more:?}) must stay within bar ({narrow_bar:?})"
            );
            assert_eq!(
                narrow_frame
                    .elements
                    .contains_key("overlay.embed_toolbar.title"),
                expect_title,
                "vp_w={vp_w}: unexpected title pill presence"
            );
        }
    }

    fn wheel(session: &Session, at: Point<Pixels>, dx: f32, dy: f32) {
        session
            .headless
            .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                position: at,
                delta: ui::ScrollDelta::Pixels(point(px(dx), px(dy))),
                modifiers: Default::default(),
                touch_phase: TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        session.platform.run_until_parked();
    }

    #[test]
    fn surface_ref_toolbar_and_open_menu_hide_when_the_card_scrolls_out() {
        let session = surface_ref_page(1280, 800, FormFactor::Desktop);
        session.view(|view, cx| {
            view.set_open_doc_handler(|_, _, _| {});
            view.edit_document(cx, |state| {
                let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
                for i in 0..60 {
                    page.add_block(
                        &format!("after-{i}"),
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "More board notes".into(),
                        },
                        Some("note"),
                        None,
                        10 + i,
                    )
                    .unwrap();
                }
            });
        });
        session.overlay(OverlayEvent::SelectBlock("sr".into()));
        let frame = session.settle();
        let card = element(&frame, "page.block.sr").bounds;
        session.click(&frame, "overlay.embed_toolbar.open_menu_trigger");
        assert!(
            session
                .settle()
                .elements
                .contains_key("overlay.embed_toolbar.open_menu")
        );
        wheel(&session, point(px(26.0), px(700.0)), 0.0, -1000.0);
        assert!(session.view(|view, _| view.scroll_offset()) > card.bottom());
        let scrolled = session.settle();
        for id in [
            "page.block.sr",
            "overlay.embed_toolbar",
            "overlay.embed_toolbar.open_menu",
        ] {
            assert!(!scrolled.elements.contains_key(id), "{id}");
        }
    }

    #[test]
    fn surface_ref_rtl_scrolled_strip_keeps_open_menu_anchored_and_clickable() {
        const TRIGGER: &str = "overlay.embed_toolbar.open_menu_trigger";
        let session = surface_ref_page(160, 800, FormFactor::Desktop);
        let requests = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let opened = requests.clone();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.set_open_doc_handler(move |request, _, _| {
                        opened.borrow_mut().push(request)
                    });
                    window.set_root_layout_direction(ui::Direction::Rtl);
                    cx.notify();
                })
                .unwrap();
        });
        session.overlay(OverlayEvent::SelectBlock("sr".into()));
        let before = session.settle();
        let bar = element(&before, "overlay.embed_toolbar").bounds;
        let copy_before = element(&before, "overlay.embed_toolbar.copy").bounds;
        wheel(
            &session,
            point(px(bar.x + 40.0), px(bar.y + bar.height * 0.5)),
            12.0,
            0.0,
        );
        let scrolled = session.settle();
        let copy = element(&scrolled, "overlay.embed_toolbar.copy").bounds;
        assert!(copy.x > copy_before.x, "copy moves with the scrolled strip");
        let trigger = element(&scrolled, TRIGGER).bounds;
        session.click(&scrolled, TRIGGER);
        let opened = session.settle();
        let menu = element(&opened, "overlay.embed_toolbar.open_menu").bounds;
        assert!(
            (menu.y - trigger.bottom() - 4.0).abs() <= 2.0,
            "menu {menu:?} follows the measured trigger {trigger:?}"
        );
        session.click(&opened, "overlay.embed_toolbar.open_menu.active_view");
        assert_eq!(
            requests.borrow().as_slice(),
            &[OpenDocRequest {
                doc_id: HOME_PAGE_ID.into(),
                mode: Some(crate::directory::EditorDocMode::Edgeless),
                block_ids: Vec::new(),
                element_ids: vec!["frame-a".into()],
                open_mode: ReferenceOpenMode::ActiveView,
            }],
        );
    }

    #[test]
    fn surface_ref_desktop_inner_toolbar_uses_flat_chips_icon_only_open_and_borderless_title() {
        for (theme, expected_bg) in [
            (
                crate::PlaygroundTheme::Light,
                ui::Hsla::from(ui::Rgba {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                }),
            ),
            (
                crate::PlaygroundTheme::Dark,
                ui::Hsla::from(ui::Rgba {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 1.0,
                }),
            ),
        ] {
            let session = surface_ref_page(1280, 800, FormFactor::Desktop);
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, _, cx| {
                        view.set_theme(theme, cx);
                        view.set_open_doc_handler(|_, _, _| {});
                        cx.notify();
                    })
                    .unwrap();
            });
            session.overlay(OverlayEvent::SelectBlock("sr".into()));
            let frame = session.settle();
            let bar = element(&frame, "overlay.embed_toolbar").bounds;
            let title = element(&frame, "overlay.embed_toolbar.title").bounds;
            let open_node = element(&frame, "overlay.embed_toolbar.open_menu_trigger");
            let open = open_node.bounds;
            let copy = element(&frame, "overlay.embed_toolbar.copy").bounds;
            let caption = element(&frame, "overlay.embed_toolbar.caption").bounds;
            let more = element(&frame, "overlay.embed_toolbar.more").bounds;

            assert!((bar.height - 24.0).abs() <= 0.5, "{theme:?}: bar={bar:?}");
            assert!(
                (open.width - 40.0).abs() <= 0.5 && (open.height - 24.0).abs() <= 0.5,
                "{theme:?}: icon-only open trigger must be 40x24, got {open:?}"
            );
            assert_eq!(open_node.text.as_deref(), Some("Open in edgeless"));
            assert!(
                (copy.x - open.right() - 4.0).abs() <= 0.5
                    && (caption.x - copy.right() - 4.0).abs() <= 0.5
                    && (more.x - caption.right() - 4.0).abs() <= 0.5,
                "{theme:?}: buttons must use 4px gap with no separators"
            );

            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |_, window, _| {
                        let scale = window.scale_factor();
                        let quads = &window.rendered_scene().quads;
                        let approx = |a: f32, b: f32| (a - b).abs() <= 1.5;
                        for (name, b) in [
                            ("title", title),
                            ("open", open),
                            ("copy", copy),
                            ("caption", caption),
                            ("more", more),
                        ] {
                            let matching: Vec<_> = quads
                                .iter()
                                .filter(|q| {
                                    let r = crate::test_scene::logical_rect(&q.bounds, scale);
                                    approx(r.x, b.x)
                                        && approx(r.y, b.y)
                                        && approx(r.w, b.width)
                                        && approx(r.h, b.height)
                                })
                                .collect();
                            assert!(
                                !matching.is_empty(),
                                "{theme:?}: missing chip quad for {name} {b:?}"
                            );
                            assert!(
                                matching
                                    .iter()
                                    .all(|q| q.border_widths == ui::Edges::default()),
                                "{theme:?}: {name} must have no border, got {:?}",
                                matching.iter().map(|q| q.border_widths).collect::<Vec<_>>()
                            );
                            assert!(
                                matching
                                    .iter()
                                    .any(|q| q.background == ui::Background::from(expected_bg)),
                                "{theme:?}: {name} background must match --affine-white"
                            );
                        }
                        // No outer actions pill wrapping open..more (exclude the full card quad).
                        let span_w = more.right() - open.x;
                        let has_outer_pill = quads.iter().any(|q| {
                            let r = crate::test_scene::logical_rect(&q.bounds, scale);
                            r.x <= open.x + 1.0
                                && r.x + r.w >= more.right() - 1.0
                                && r.w >= span_w - 1.0
                                && r.y <= bar.y + 1.0
                                && r.h >= 22.0
                                && r.h <= 44.0
                        });
                        assert!(
                            !has_outer_pill,
                            "{theme:?}: desktop inner toolbar must not draw an outer actions pill"
                        );
                    })
                    .unwrap();
            });

            // Hovering a chip and opening the More menu must keep the opaque --affine-white chip
            // background underneath the translucent hover/active overlay.
            move_to(
                &session,
                point(
                    px(copy.x + copy.width * 0.5),
                    px(copy.y + copy.height * 0.5),
                ),
            );
            let _ = session.settle();
            let assert_opaque_chip = |label: &str, b: ui::SnapshotRect| {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |_, window, _| {
                            let scale = window.scale_factor();
                            let approx = |x: f32, y: f32| (x - y).abs() <= 1.5;
                            let matching: Vec<_> = window
                                .rendered_scene()
                                .quads
                                .iter()
                                .filter(|q| {
                                    let r = crate::test_scene::logical_rect(&q.bounds, scale);
                                    approx(r.x, b.x)
                                        && approx(r.y, b.y)
                                        && approx(r.w, b.width)
                                        && approx(r.h, b.height)
                                })
                                .collect();
                            assert!(
                                matching
                                    .iter()
                                    .any(|q| q.background == ui::Background::from(expected_bg)),
                                "{theme:?} {label}: chip must keep opaque --affine-white fill"
                            );
                            assert!(
                                matching.len() >= 2,
                                "{theme:?} {label}: expected hover/active overlay quad above opaque chip, got {}",
                                matching.len()
                            );
                        })
                        .unwrap();
                });
            };
            assert_opaque_chip("hovered copy", copy);

            session.click(&frame, "overlay.embed_toolbar.more");
            let with_more = session.settle();
            assert!(
                with_more
                    .elements
                    .contains_key("overlay.embed_toolbar.more_menu")
            );
            assert_opaque_chip("active more", more);

            // Clicking the icon-only open trigger opens the 4-item menu starting with Open in edgeless.
            session.click(&frame, "overlay.embed_toolbar.open_menu_trigger");
            let opened = session.settle();
            assert!(
                opened
                    .elements
                    .contains_key("overlay.embed_toolbar.open_menu")
            );
            assert_eq!(
                element(&opened, "overlay.embed_toolbar.open_menu.active_view")
                    .text
                    .as_deref(),
                Some("Open in edgeless")
            );
        }
    }

    #[test]
    fn linked_card_copy_and_alias_edit_update_the_cached_frame() {
        use crate::directory::{EditorDocId, EditorDocPreview, InMemoryDocDirectory};
        use ui::EntityInputHandler;

        let session = surface_ref_page(900, 1050, FormFactor::Desktop);
        session.view(|view, cx| {
            view.edit_document(cx, |state| {
                state
                    .workspace
                    .page_mut(HOME_PAGE_ID)
                    .unwrap()
                    .add_block(
                        "linked",
                        BlockSpec::EmbedLinkedDoc {
                            page_id: "guide".into(),
                            style: "horizontal".into(),
                            caption: String::new(),
                        },
                        Some("note"),
                        None,
                        20,
                    )
                    .unwrap();
            });
            let mut directory = InMemoryDocDirectory::with_namespace("card-test");
            directory.upsert_preview(
                EditorDocId::from("guide"),
                EditorDocPreview {
                    title: "Original title".into(),
                    snippet: "Original description".into(),
                    updated_at_ms: 0,
                    revision: 1,
                },
            );
            view.set_doc_directory(Box::new(directory));
            view.set_block_link_origin(Some("https://example.com"));
        });
        let select = || session.overlay(OverlayEvent::SelectBlock("linked".into()));
        let click = |suffix: &str| {
            session.click(
                &session.settle(),
                &format!("overlay.embed_toolbar.{suffix}"),
            )
        };
        let clipboard = || session.view(|_, cx| cx.read_from_clipboard().unwrap().text().unwrap());
        let body = || {
            session.frame();
            session.view(|view, _| {
                view.flow_layout()
                    .unwrap()
                    .block("linked")
                    .unwrap()
                    .body
                    .clone()
            })
        };
        let title = || body().plain.clone();
        let change = |range, value: &str| {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.replace_text_in_range(range, value, w, cx);
                    })
                    .unwrap()
            })
        };
        select();
        assert_eq!(title(), "Original title");
        click("copy_link");
        assert!(clipboard().contains("/guide"));
        let expected = session.view(|view, _| view.page_block_url(HOME_PAGE_ID, &["linked"]));
        for row in ["copy_markdown", "copy_link_to_block"] {
            click("more");
            click(&format!("more.{row}"));
            let copied = clipboard();
            if row == "copy_markdown" {
                assert!(
                    copied.starts_with('[') && copied.contains("](") && copied.ends_with("/guide)")
                );
            } else {
                assert_eq!(copied, expected);
            }
        }

        let original = body();
        click("edit");
        session.key("tab");
        change(Some(0..20), "Description only");
        click("card_edit_prompt.save");
        assert!(!std::rc::Rc::ptr_eq(&original, &body()));
        assert_eq!(title(), "Original title");
        session.undo();

        select();
        click("edit");
        change(None, "");
        let before = session.written();
        session.overlay(OverlayEvent::BookmarkApply);
        assert_eq!(session.written(), before);
        assert_eq!(title(), "Original title");
        change(None, "Renamed");
        session.key("tab");
        change(Some(0..20), "Updated description");
        click("card_edit_prompt.save");
        assert_eq!(title(), "Renamed");
        click("more");
        click("more.copy_markdown");
        assert!(clipboard().starts_with("[Renamed]("));
        session.view(|view, _| {
            assert_eq!(
                view.page_snapshot().unwrap().block("linked").unwrap().props["prop:description"],
                "Updated description"
            );
        });
        session.undo();
        assert_eq!(title(), "Original title");
        select();
        click("edit");
        change(None, "Renamed");
        click("card_edit_prompt.save");
        assert_eq!(title(), "Renamed");
        select();
        click("edit");
        click("card_edit_prompt.reset");
        assert_eq!(title(), "Original title");
        session.view(|view, _| {
            assert!(
                view.page_snapshot().unwrap().block("linked").unwrap().props["prop:description"]
                    .is_null()
            );
        });
        session.undo();
        assert_eq!(title(), "Renamed");
    }
    #[test]
    fn media_more_copies_markdown_for_each_card_type() {
        use blocksuite_playground_doc::read::ExternalEmbedKind;
        use ui::ClipboardItem;

        const URL: &str = "https://example.com/source";
        let cases = [
            (
                BlockSpec::Bookmark {
                    url: URL.into(),
                    title: Some("Guide".into()),
                    description: None,
                },
                "bookmark_toolbar",
                "copy_markdown",
                format!("[Guide]({URL})"),
            ),
            (
                BlockSpec::ExternalEmbed {
                    kind: ExternalEmbedKind::Youtube,
                    url: URL.into(),
                    title: Some("Video".into()),
                    description: None,
                    html: None,
                    caption: String::new(),
                },
                "embed_toolbar",
                "more.copy_markdown",
                format!("[Video]({URL})"),
            ),
            (
                BlockSpec::EmbedLinkedDoc {
                    page_id: "guide".into(),
                    style: "horizontal".into(),
                    caption: String::new(),
                },
                "embed_toolbar",
                "more.copy_markdown",
                String::new(),
            ),
            (
                BlockSpec::EmbedSyncedDoc {
                    page_id: "guide".into(),
                    caption: String::new(),
                },
                "embed_toolbar",
                "more.copy_markdown",
                String::new(),
            ),
            (
                BlockSpec::Image {
                    source_id: "cover".into(),
                    caption: "Cover".into(),
                    width: 180.0,
                    height: 100.0,
                    xywh: None,
                },
                "image_toolbar",
                "copy_markdown",
                "![Cover](assets/cover)".into(),
            ),
            (
                BlockSpec::Attachment {
                    name: "Guide.pdf".into(),
                    size: 128,
                    mime_type: "application/pdf".into(),
                    source_id: "guide-file".into(),
                    caption: String::new(),
                    embed: false,
                },
                "attachment_toolbar",
                "more.copy_markdown",
                "[Guide.pdf](assets/guide-file)".into(),
            ),
        ];
        for (spec, toolbar, row, expected) in cases {
            let session = surface_ref_page(900, 680, FormFactor::Desktop);
            session.view(|view, cx| {
                view.edit_document(cx, |state| {
                    state
                        .workspace
                        .page_mut(HOME_PAGE_ID)
                        .unwrap()
                        .add_block("media", spec, Some("note"), Some(0), 20)
                        .unwrap();
                });
                cx.write_to_clipboard(ClipboardItem::new_string("PREVIOUS TEXT".into()));
            });
            session.overlay(OverlayEvent::SelectBlock("media".into()));
            session.click(&session.settle(), &format!("overlay.{toolbar}.more"));
            session.click(&session.settle(), &format!("overlay.{toolbar}.{row}"));
            let actual = session.view(|_, cx| cx.read_from_clipboard().unwrap().text().unwrap());
            let expected = if expected.is_empty() {
                session.view(|v, _| {
                    let url = v.workspace_link_url("guide", None, &[] as &[&str], &[] as &[&str]);
                    format!("[Untitled]({url})")
                })
            } else {
                expected
            };
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn card_alias_fields_place_the_caret_at_a_mouse_hit() {
        use crate::theme::{FONT_SANS, TYPOGRAPHY};
        use ui::{EntityInputHandler, TextRun};

        let session = surface_ref_page(900, 620, FormFactor::Desktop);
        session.view(|view, cx| {
            view.edit_document(cx, |state| {
                state
                    .workspace
                    .page_mut(HOME_PAGE_ID)
                    .unwrap()
                    .add_block(
                        "bookmark",
                        BlockSpec::Bookmark {
                            url: "https://example.com".into(),
                            title: Some("ABCDEFGH".into()),
                            description: Some("12345678".into()),
                        },
                        Some("note"),
                        Some(0),
                        20,
                    )
                    .unwrap();
            })
        });
        session.overlay(OverlayEvent::SelectBlock("bookmark".into()));
        session.click(&session.settle(), "overlay.bookmark_toolbar.edit");
        for (field, text, insert) in [("title", "ABCDEFGH", "!"), ("description", "12345678", "?")]
        {
            let bounds = element(
                &session.settle(),
                &format!("overlay.embed_toolbar.card_edit_prompt.{field}"),
            )
            .bounds;
            let advance = session.app.update(|cx| {
                session
                    .window
                    .update(cx, |_, window, _| {
                        let line = window.text_system().shape_line(
                            text.into(),
                            px(TYPOGRAPHY.font_sm_px),
                            &[TextRun {
                                len: text.len(),
                                font: ui::font(FONT_SANS),
                                color: ui::rgb(0).into(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            }],
                            None,
                        );
                        f32::from(line.x_for_index(4))
                    })
                    .unwrap()
            });
            let x = bounds.x + 11.0 + advance;
            let y = bounds.y + bounds.height * 0.5;
            session.press(x, y, 1);
            session.release(x, y);
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.replace_text_in_range(None, insert, w, cx);
                    })
                    .unwrap()
            });
        }
        session.click(
            &session.settle(),
            "overlay.embed_toolbar.card_edit_prompt.save",
        );
        session.view(|v, _| {
            let node = v.page_snapshot().unwrap().block("bookmark").unwrap();
            assert_eq!(node.props["prop:title"], "ABCD!EFGH");
            assert_eq!(node.props["prop:description"], "1234?5678");
        });
    }

    #[test]
    fn card_alias_description_supports_multiline_nav_utf16_maxlength_ime_and_save() {
        use blocksuite_editor::overlays::CardAliasField;
        use ui::{EntityInputHandler, KeyDownEvent, Keystroke, Modifiers, audit_frame_snapshot};

        let dispatch_key = |session: &Session, key: &str, shift: bool| {
            session.frame();
            session.platform.run_until_parked();
            session
                .headless
                .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: Keystroke {
                        modifiers: Modifiers {
                            shift,
                            ..Modifiers::default()
                        },
                        key: key.to_string(),
                        key_char: None,
                    },
                    is_held: false,
                    prefer_character_input: false,
                }));
            session.platform.run_until_parked();
        };

        let session = surface_ref_page(900, 620, FormFactor::Desktop);
        let pre_long = "x".repeat(510);
        session.view(|view, cx| {
            view.edit_document(cx, |state| {
                state
                    .workspace
                    .page_mut(HOME_PAGE_ID)
                    .unwrap()
                    .add_block(
                        "bookmark",
                        BlockSpec::Bookmark {
                            url: "https://example.com".into(),
                            title: Some("Original Title".into()),
                            description: Some(pre_long.clone()),
                        },
                        Some("note"),
                        Some(0),
                        20,
                    )
                    .unwrap();
            })
        });
        session.overlay(OverlayEvent::SelectBlock("bookmark".into()));
        session.click(&session.settle(), "overlay.bookmark_toolbar.edit");
        let snap = session.settle();
        let audit = audit_frame_snapshot(&snap);
        assert!(audit.is_empty(), "snapshot audit failed: {audit:?}");
        let desc_bounds =
            element(&snap, "overlay.embed_toolbar.card_edit_prompt.description").bounds;
        assert!(
            desc_bounds.height >= 80.0 && desc_bounds.height <= 160.0,
            "expected description min/max height [80, 160], got {}",
            desc_bounds.height
        );

        // Pre-existing description > 500 chars is preserved intact on open.
        session.view(|v, _| {
            let (_, edit) = v.overlays.card_alias_prompt().unwrap();
            assert_eq!(edit.description.text().encode_utf16().count(), 510);
            assert_eq!(edit.focus, CardAliasField::Title);
        });

        // Shift+Enter in Title does not save or close.
        dispatch_key(&session, "enter", true);
        session.view(|v, _| assert!(v.overlays.card_alias_prompt().is_some()));

        // Tab focuses Description.
        dispatch_key(&session, "tab", false);
        session.view(|v, _| {
            let (_, edit) = v.overlays.card_alias_prompt().unwrap();
            assert_eq!(edit.focus, CardAliasField::Description);
        });

        // Clear description and verify Shift+Enter inserts newlines, plus Up/Down & mouse hit.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(Some(0..510), "Alpha line", w, cx);
                })
                .unwrap();
        });
        dispatch_key(&session, "enter", true);
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(None, "Beta second line with enough words to wrap in the description field cleanly", w, cx);
                })
                .unwrap();
        });
        let snap = session.settle();
        let (focus_before_up, line_ranges) = session.view(|v, _| {
            let (_, edit) = v.overlays.card_alias_prompt().unwrap();
            (
                edit.description.input.focus(),
                edit.description_visual_line_ranges(),
            )
        });
        assert!(
            line_ranges.len() >= 3,
            "expected >= 3 visual lines, got {line_ranges:?}"
        );
        dispatch_key(&session, "up", false);
        let focus_after_up = session.view(|v, _| {
            v.overlays
                .card_alias_prompt()
                .unwrap()
                .1
                .description
                .input
                .focus()
        });
        assert!(
            focus_after_up < focus_before_up,
            "Up arrow should move caret to previous visual line ({focus_after_up} < {focus_before_up})"
        );
        dispatch_key(&session, "down", false);
        let focus_after_down = session.view(|v, _| {
            v.overlays
                .card_alias_prompt()
                .unwrap()
                .1
                .description
                .input
                .focus()
        });
        assert!(focus_after_down > focus_after_up);

        // Mouse click on the first visual line moves caret into line 0 (`0..=line_ranges[0].1`).
        let desc_bounds =
            element(&snap, "overlay.embed_toolbar.card_edit_prompt.description").bounds;
        session.press(desc_bounds.x + 20.0, desc_bounds.y + 10.0, 1);
        session.release(desc_bounds.x + 20.0, desc_bounds.y + 10.0);
        let hit_off = session.view(|v, _| {
            v.overlays
                .card_alias_prompt()
                .unwrap()
                .1
                .description
                .input
                .focus()
        });
        assert!(
            hit_off <= line_ranges[0].1,
            "expected click on row 0 <= {}, got {hit_off}",
            line_ranges[0].1
        );

        // Enforce 500 UTF-16 code-unit limit on edits without tearing surrogate pairs.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let prefix_498 = "a".repeat(498);
                    let total = v
                        .overlays
                        .card_alias_prompt()
                        .unwrap()
                        .1
                        .description
                        .text()
                        .encode_utf16()
                        .count();
                    v.replace_text_in_range(Some(0..total), &prefix_498, w, cx);
                    v.replace_text_in_range(None, "🌲西", w, cx);
                })
                .unwrap();
        });
        session.view(|v, _| {
            let desc = v.overlays.card_alias_prompt().unwrap().1.description.text();
            assert_eq!(desc.encode_utf16().count(), 500);
            assert!(desc.ends_with("🌲") && !desc.ends_with("西"));
        });
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let prefix_499 = "b".repeat(499);
                    v.replace_text_in_range(Some(0..500), &prefix_499, w, cx);
                    v.replace_text_in_range(None, "🌲", w, cx);
                })
                .unwrap();
        });
        session.view(|v, _| {
            let desc = v.overlays.card_alias_prompt().unwrap().1.description.text();
            assert_eq!(desc.encode_utf16().count(), 499);
        });

        // Escape cancels without saving.
        dispatch_key(&session, "escape", false);
        session.view(|v, _| {
            assert!(v.overlays.card_alias_prompt().is_none());
            let node = v.page_snapshot().unwrap().block("bookmark").unwrap();
            assert_eq!(node.props["prop:description"], pre_long);
        });

        // Re-open, test IME composing Enter vs bare Enter save + single Undo.
        session.click(&session.settle(), "overlay.bookmark_toolbar.edit");
        session.settle();
        dispatch_key(&session, "tab", false);
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let total = v
                        .overlays
                        .card_alias_prompt()
                        .unwrap()
                        .1
                        .description
                        .text()
                        .encode_utf16()
                        .count();
                    v.replace_text_in_range(Some(0..total), "  Line 1", w, cx);
                })
                .unwrap();
        });
        dispatch_key(&session, "enter", true);
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(None, "Line 2", w, cx);
                    v.replace_and_mark_text_in_range(None, "!", None, w, cx);
                })
                .unwrap();
        });
        // Enter while IME composition active commits preedit only and keeps modal open.
        dispatch_key(&session, "enter", false);
        session.view(|v, _| assert!(v.overlays.card_alias_prompt().is_some()));

        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(None, "!   ", w, cx);
                })
                .unwrap();
        });
        // Unmodified Enter saves trimmed multiline description and closes modal.
        dispatch_key(&session, "enter", false);
        session.view(|v, _| {
            assert!(v.overlays.card_alias_prompt().is_none());
            let node = v.page_snapshot().unwrap().block("bookmark").unwrap();
            assert_eq!(node.props["prop:title"], "Original Title");
            assert_eq!(node.props["prop:description"], "Line 1\nLine 2!");
        });

        session.undo();
        session.view(|v, _| {
            let node = v.page_snapshot().unwrap().block("bookmark").unwrap();
            assert_eq!(node.props["prop:description"], pre_long);
        });
    }

    #[test]
    fn card_alias_description_wheel_scroll_keeps_caret_and_key_reveals_caret() {
        use ui::{EntityInputHandler, KeyDownEvent, Keystroke, Modifiers};

        let session = surface_ref_page(900, 620, FormFactor::Desktop);
        let long_desc = (1..=20)
            .map(|i| format!("row {i:02} sample"))
            .collect::<Vec<_>>()
            .join("\n");
        let end_u16 = long_desc.encode_utf16().count();
        assert_eq!(end_u16, 279);
        session.view(|view, cx| {
            view.edit_document(cx, |state| {
                state
                    .workspace
                    .page_mut(HOME_PAGE_ID)
                    .unwrap()
                    .add_block(
                        "bookmark",
                        BlockSpec::Bookmark {
                            url: "https://example.com".into(),
                            title: Some("Scroll Card".into()),
                            description: Some(long_desc.clone()),
                        },
                        Some("note"),
                        Some(0),
                        20,
                    )
                    .unwrap();
            })
        });
        session.overlay(OverlayEvent::SelectBlock("bookmark".into()));
        session.click(&session.settle(), "overlay.bookmark_toolbar.edit");

        // On initial open (Title focused), Description stays scrolled to row 1 at the top.
        let initial_snap = session.settle();
        let initial_bounds = element(
            &initial_snap,
            "overlay.embed_toolbar.card_edit_prompt.description",
        )
        .bounds;
        let initial_hit = session.view(|v, _| {
            let (_, edit) = v.overlays.card_alias_prompt().unwrap();
            assert_eq!(
                edit.focus,
                blocksuite_editor::overlays::CardAliasField::Title
            );
            assert!(!edit.reveal_caret);
            edit.description.bounds().expect("description bounds")
        });
        assert!((initial_hit.x - initial_bounds.x).abs() < 1.0);
        session.view(|v, _| {
            let hit = v
                .overlays
                .card_alias_prompt()
                .unwrap()
                .1
                .description
                .input
                .selection
                .clone();
            assert_eq!(hit, end_u16..end_u16);
        });
        session.key("tab");

        let probe = || {
            let snap = session.settle();
            let bounds =
                element(&snap, "overlay.embed_toolbar.card_edit_prompt.description").bounds;
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        let top_hit = v.character_index_for_point(
                            point(px(bounds.x + 16.0), px(bounds.y + 12.0)),
                            w,
                            cx,
                        );
                        let focus = v
                            .overlays
                            .card_alias_prompt()
                            .unwrap()
                            .1
                            .description
                            .input
                            .focus();
                        (bounds, top_hit, focus)
                    })
                    .unwrap()
            })
        };

        let (bounds_before, top_before, focus_before) = probe();
        assert_eq!(focus_before, end_u16);
        assert!(
            top_before.is_some_and(|idx| idx > 100),
            "expected description scrolled to reveal end caret, got top_hit={top_before:?}"
        );

        let wheel_pos = point(px(bounds_before.x + 30.0), px(bounds_before.y + 50.0));
        for _ in 0..3 {
            session
                .headless
                .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                    position: wheel_pos,
                    delta: ui::ScrollDelta::Pixels(point(px(0.0), px(108.0))),
                    modifiers: Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Pointer,
                }));
            session.frame();
            session.platform.run_until_parked();
        }

        let (bounds_after, top_after, focus_after) = probe();
        assert_eq!(focus_after, end_u16, "wheel scroll must not move the caret");
        assert_eq!(
            bounds_after.y, bounds_before.y,
            "wheel over description must stop propagation so page stays still"
        );
        assert!(
            top_after.is_some_and(|idx| idx <= 13),
            "expected upward wheel to scroll description back to row 0, got top_hit={top_after:?}"
        );

        // Moving the caret via keyboard reveals the caret again.
        session
            .headless
            .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke {
                    modifiers: Modifiers::default(),
                    key: "up".to_string(),
                    key_char: None,
                },
                is_held: false,
                prefer_character_input: false,
            }));
        session.platform.run_until_parked();
        let (_, top_after_key, focus_after_key) = probe();
        assert!(focus_after_key < end_u16);
        assert!(
            top_after_key.is_some_and(|idx| idx > 100),
            "expected arrow key to reveal moved caret, got top_hit={top_after_key:?}"
        );
    }

    #[test]
    fn card_alias_initial_open_top_and_cross_line_drag_select_replace() {
        use ui::{
            EntityInputHandler, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
        };

        let session = surface_ref_page(900, 620, FormFactor::Desktop);
        let long_desc = (1..=20)
            .map(|i| format!("row {i:02} sample"))
            .collect::<Vec<_>>()
            .join("\n");
        session.view(|view, cx| {
            view.edit_document(cx, |state| {
                state
                    .workspace
                    .page_mut(HOME_PAGE_ID)
                    .unwrap()
                    .add_block(
                        "bookmark",
                        BlockSpec::Bookmark {
                            url: "https://example.com".into(),
                            title: Some("Drag Card".into()),
                            description: Some(long_desc.clone()),
                        },
                        Some("note"),
                        Some(0),
                        20,
                    )
                    .unwrap();
            })
        });
        session.overlay(OverlayEvent::SelectBlock("bookmark".into()));
        session.click(&session.settle(), "overlay.bookmark_toolbar.edit");
        let desc_bounds = element(
            &session.settle(),
            "overlay.embed_toolbar.card_edit_prompt.description",
        )
        .bounds;

        // Clicking row 1 right after initial open (while Title had focus) hits row 0 (`<= 13`),
        // confirming Description opened scrolled to the top rather than jumping to the bottom.
        let (x0, y0) = (desc_bounds.x + 17.0, desc_bounds.y + 12.0);
        session.press(x0, y0, 1);
        session.release(x0, y0);
        let click_offset = session.view(|v, _| {
            v.overlays
                .card_alias_prompt()
                .unwrap()
                .1
                .description
                .input
                .focus()
        });
        assert!(
            click_offset <= 13,
            "initial open must show row 0 at top of description box, got offset {click_offset}"
        );

        // Shift+Click extends selection across lines.
        let (x_shift, y_shift) = (desc_bounds.x + 56.0, desc_bounds.y + 34.0);
        session
            .headless
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(x_shift), px(y_shift)),
                modifiers: Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                click_count: 1,
                first_mouse: false,
            }));
        session.platform.run_until_parked();
        session.release(x_shift, y_shift);
        let shift_sel = session.view(|v, _| {
            v.overlays
                .card_alias_prompt()
                .unwrap()
                .1
                .description
                .input
                .selection
                .clone()
        });
        assert!(
            shift_sel.start == click_offset && shift_sel.end > 14,
            "Shift+Click should extend selection across rows, got {shift_sel:?}"
        );

        // Cross-line drag from row 1 to row 3 replaces the dragged span on input and Enter save.
        let (x1, y1) = (desc_bounds.x + 72.0, desc_bounds.y + 56.0);
        session.press(x0, y0, 1);
        session.pointer(x0 + 12.0, y0 + 4.0, true);
        session.pointer(x1, y1, true);
        session.release(x1, y1);
        let drag_sel = session.view(|v, _| {
            v.overlays
                .card_alias_prompt()
                .unwrap()
                .1
                .description
                .input
                .selection
                .clone()
        });
        assert!(
            drag_sel.start <= 5 && drag_sel.end >= 32,
            "expected cross-line drag selection from row 1 to row 3, got {drag_sel:?}"
        );

        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(None, "X", w, cx);
                })
                .unwrap();
        });
        let replaced_body = session.view(|v, _| {
            v.overlays
                .card_alias_prompt()
                .unwrap()
                .1
                .description
                .text()
                .to_owned()
        });
        assert!(
            !replaced_body.contains("row 02 sample"),
            "row 2 must be replaced: {replaced_body:?}"
        );
        assert!(
            replaced_body.contains('X'),
            "replacement X must be present: {replaced_body:?}"
        );
        assert!(replaced_body.len() < long_desc.len());

        session
            .headless
            .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke {
                    modifiers: Modifiers::default(),
                    key: "enter".to_string(),
                    key_char: None,
                },
                is_held: false,
                prefer_character_input: false,
            }));
        session.platform.run_until_parked();
        session.view(|v, _| {
            assert!(v.overlays.card_alias_prompt().is_none());
            let node = v.page_snapshot().unwrap().block("bookmark").unwrap();
            assert_eq!(node.props["prop:description"], replaced_body);
        });
    }

    #[test]
    fn surface_ref_title_pill_fits_full_title_in_wide_card_and_clamps_before_actions() {
        let make_page = |viewport_w: u32, title: &str| {
            let session = open_with_options(
                viewport_w,
                800,
                PlaygroundOptions {
                    form_factor: FormFactor::Desktop,
                    ..PlaygroundOptions::default()
                },
            );
            let mut state = DocState::new("surface-ref-title", 97).unwrap();
            state
                .workspace
                .create_page(HOME_PAGE_ID, "SurfaceRef Title", 1)
                .unwrap();
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            for (id, parent, spec) in [
                (
                    "root",
                    None,
                    BlockSpec::Page {
                        title: "SurfaceRef Title".into(),
                    },
                ),
                ("surface", Some("root"), BlockSpec::Surface),
                (
                    "frame-a",
                    Some("surface"),
                    BlockSpec::Frame {
                        title: title.into(),
                        xywh: Some("[0,0,400,300]".into()),
                        presentation_index: Some("a0".into()),
                    },
                ),
                (
                    "note",
                    Some("root"),
                    BlockSpec::Note {
                        xywh: Some("[0,400,800,600]".into()),
                    },
                ),
                (
                    "sr",
                    Some("note"),
                    BlockSpec::SurfaceRef {
                        reference: "frame-a".into(),
                        ref_flavour: "affine:frame".into(),
                        caption: String::new(),
                    },
                ),
            ] {
                page.add_block(id, spec, parent, None, 2).unwrap();
            }
            session.view(|view, cx| {
                view.set_document(state, cx);
                view.set_open_doc_handler(|_, _, _| {});
            });
            session.settle();
            session.overlay(OverlayEvent::SelectBlock("sr".into()));
            session.settle();
            session
        };

        let shaped_width = |session: &Session, title: &str| -> f32 {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |_, window, _| {
                        let mut font = window.text_style().font();
                        font.family = "Inter".into();
                        font.weight = ui::FontWeight::MEDIUM;
                        let run = ui::TextRun {
                            len: title.len(),
                            font,
                            color: ui::Hsla::black(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line = window.text_system().shape_line(
                            title.to_string().into(),
                            px(blocksuite_editor::theme::TYPOGRAPHY.font_xs_px),
                            &[run],
                            None,
                        );
                        f32::from(line.width)
                    })
                    .unwrap()
            })
        };

        // Wide ~750px card: full title must fit without premature truncation and stay left of actions.
        for label in [
            "Mind Map",
            "Frame 1",
            "Workspace Overview",
            "Quarterly Architecture Review and Milestone Planning Board",
        ] {
            let session = make_page(1280, label);
            let frame = session.frame();
            let bar = element(&frame, "overlay.embed_toolbar").bounds;
            let title = element(&frame, "overlay.embed_toolbar.title").bounds;
            let open = element(&frame, "overlay.embed_toolbar.open_menu_trigger").bounds;
            let min_full_w = 2.0 * 4.0 + 16.0 + 4.0 + shaped_width(&session, label);
            assert!(
                title.width + 0.5 >= min_full_w,
                "`{label}` pill width {} must fit full shaped width {min_full_w} (bar={bar:?})",
                title.width
            );
            assert!(
                title.right() + 7.5 <= open.x,
                "`{label}` pill {title:?} must keep >= 8px gap before actions {open:?}"
            );
        }

        // Very long title in a narrow card must clamp cleanly before the action buttons with no overlap.
        let long_title =
            "Very Long Surface Reference Title That Exceeds Available Toolbar Width By Far";
        let narrow = make_page(360, long_title);
        let frame = narrow.frame();
        let title = element(&frame, "overlay.embed_toolbar.title").bounds;
        let open = element(&frame, "overlay.embed_toolbar.open_menu_trigger").bounds;
        assert!(
            title.right() + 7.5 <= open.x,
            "narrow long title pill {title:?} must not overlap actions {open:?}"
        );
    }
}
