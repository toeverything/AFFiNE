//! Canvas media & embed block toolbar actions (`Caption`, `Card/Embed` view toggle,
//! `Style`, `Rotate`, `Scale`, `Open`, `Copy link`, `Reload`, `Info`, `Download`).

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, ExternalEmbedKind, PageSnapshot},
    schema::{BlockSpec, json_to_session_value},
};
use ui::{Context, Window};
use y_octo::{Any, SessionValue};

use crate::{
    BlobFetchState, DocPanelTab, PlaygroundView,
    block_flow::{ImageSlot, embed_card_size},
    edgeless::CanvasCardScale,
    overlays::{
        EmbedToolbarAction, OverlayEvent, ReferenceOpenMode, block_caption_text,
        embed_view_kind_for_url, open_doc_request_from_json_params,
    },
    room_client::RoomCommand,
};

use super::{DocCanvasView, EdgelessElementAction, SpatialItemInfo, SpatialItemKind, prop_f32};

/// Host and interaction state for the Edgeless view.
#[derive(Default)]
pub(crate) struct EdgelessHostRuntime {
    pub(crate) inside_peek: bool,
    pub(crate) capture_flag: Option<std::rc::Rc<std::cell::Cell<bool>>>,
    pub(crate) quick_connect_hover_timer: Option<ui::Task<()>>,
    pub(crate) quick_connect_hover_gen: u64,
    pub(crate) doc_canvas_view: DocCanvasView,
    pub(crate) on_doc_canvas_view_change: Option<super::DocCanvasViewFn>,
    pub(crate) surface_cards: std::rc::Rc<super::SurfaceCardRegistry>,
    pub(crate) surface_card_action_handler: Option<super::SurfaceCardActionHandler>,
    pub(crate) region_tools: super::region_tools::EdgelessRegionRuntime,
}

/// Caption of a captioned canvas block, empty when it has none.
fn caption_of(node: &BlockNode) -> String {
    block_caption_text(&node.content)
        .unwrap_or_default()
        .to_string()
}

/// Frame for a card or embed view conversion, keeping its scale and top-left corner.
fn standard_frame(single: &SpatialItemInfo, node: &BlockNode, style: &str) -> [f64; 4] {
    let (w, h) = embed_card_size(style).unwrap_or((752.0, 544.0));
    let scale = f64::from(prop_f32(node, "prop:scale", 1.0).clamp(0.1, 10.0));
    [
        f64::from(single.rect.x),
        f64::from(single.rect.y),
        f64::from(w) * scale,
        f64::from(h) * scale,
    ]
}

/// `prop:style` BlockSuite gives an external embed in embed view.
fn embed_view_style(kind: ExternalEmbedKind) -> Option<&'static str> {
    match kind {
        ExternalEmbedKind::Youtube | ExternalEmbedKind::Loom => Some("video"),
        ExternalEmbedKind::Figma => Some("figma"),
        ExternalEmbedKind::Github => Some("horizontal"),
        ExternalEmbedKind::Html => Some("html"),
        ExternalEmbedKind::Iframe | ExternalEmbedKind::Web => None,
    }
}

fn find_parent_block_id(snapshot: &PageSnapshot, block_id: &str) -> Option<String> {
    let root = snapshot.root.as_ref()?;
    for node in root.walk() {
        if node.children.iter().any(|c| c.id == block_id) {
            return Some(node.id.clone());
        }
    }
    None
}

impl PlaygroundView {
    pub(super) fn apply_edgeless_media_action(
        &mut self,
        action: &EdgelessElementAction,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(single) = self.edgeless.authoring.single_selected().cloned() else {
            return;
        };
        let non_write = matches!(
            action,
            EdgelessElementAction::MediaOpenLink
                | EdgelessElementAction::MediaCopyLink
                | EdgelessElementAction::MediaDownload
                | EdgelessElementAction::MediaInfo
        );
        if single.kind != SpatialItemKind::SurfaceBlock
            || ((single.locked || self.is_edgeless_write_readonly()) && !non_write)
        {
            return;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let Some(node) = snapshot.block(&single.id) else {
            return;
        };
        let block_id = single.id.clone();
        let now_ms = self.now_ms(cx) as u64;
        match action {
            EdgelessElementAction::MediaCaption => {
                self.dismiss_edgeless_element_popovers();
                if let Some(win) = window {
                    self.focus_caption(block_id, None, 1, false, win, cx);
                }
            }
            EdgelessElementAction::MediaToggleView => {
                self.apply_edgeless_media_toggle_view(&snapshot, node, &single, now_ms, cx);
            }
            EdgelessElementAction::MediaSetCardStyle(style) => {
                self.edgeless.authoring.open_sub_menu = None;
                let size = match (&node.content, style.as_str()) {
                    (BlockContent::Attachment { .. }, "horizontalThin" | "cubeThick")
                    | (
                        BlockContent::Bookmark { .. } | BlockContent::EmbedLinkedDoc { .. },
                        "horizontal" | "list" | "vertical" | "cube",
                    ) => embed_card_size(style),
                    _ => None,
                };
                let Some((width, height)) = size else {
                    cx.notify();
                    return;
                };
                let reset_scale = prop_f32(node, "prop:scale", 1.0) != 1.0;
                let style = style.clone();
                let frame = [
                    f64::from(single.rect.x),
                    f64::from(single.rect.y),
                    f64::from(width),
                    f64::from(height),
                ];
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        page.set_block_prop(
                            &block_id,
                            "prop:style",
                            SessionValue::Any(Any::String(style.clone())),
                            now_ms,
                        )?;
                        page.set_block_xywh(&block_id, frame, now_ms)?;
                        if reset_scale {
                            page.set_block_prop(
                                &block_id,
                                "prop:scale",
                                SessionValue::Any(Any::Float64(1.0.into())),
                                now_ms,
                            )?;
                        }
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(c) = commit {
                    self.did_edgeless_doc_commit(c, cx);
                } else {
                    cx.notify();
                }
            }
            EdgelessElementAction::MediaRotateCw => {
                let next_rot = ((single.rotate_deg as f64) + 90.0).rem_euclid(360.0);
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        page.set_block_rotate(&block_id, next_rot, now_ms)?;
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(c) = commit {
                    self.did_edgeless_doc_commit(c, cx);
                }
            }
            EdgelessElementAction::MediaSetScale(scale) => {
                self.edgeless.authoring.open_sub_menu = None;
                self.apply_canvas_card_scale(node, *scale, now_ms, cx);
            }
            EdgelessElementAction::MediaOpenLink => match &node.content {
                BlockContent::Bookmark { url, .. } | BlockContent::ExternalEmbed { url, .. }
                    if url.starts_with("http://") || url.starts_with("https://") =>
                {
                    cx.open_url(url);
                }
                BlockContent::EmbedLinkedDoc { page_id, .. }
                | BlockContent::EmbedSyncedDoc { page_id, .. }
                    if !page_id.is_empty() && self.active_doc_id() != Some(page_id.as_str()) =>
                {
                    let request = open_doc_request_from_json_params(
                        page_id.clone(),
                        ReferenceOpenMode::ActiveView,
                        node.props.get("prop:params"),
                    );
                    self.dismiss_edgeless_element_popovers();
                    if let Some(win) = window {
                        self.dispatch_open_doc_request(request, win, cx);
                    } else {
                        self.open_doc_in_playground(request, None, cx);
                    }
                }
                _ => {}
            },
            EdgelessElementAction::MediaCopyLink => {
                self.copy_media_card_link(node, cx);
            }
            EdgelessElementAction::MediaEditDescription => {
                if matches!(
                    node.content,
                    BlockContent::EmbedLinkedDoc { .. } | BlockContent::Bookmark { .. }
                ) && let Some(win) = window
                {
                    self.dismiss_edgeless_element_popovers();
                    self.dispatch_overlay(
                        OverlayEvent::EmbedToolbarAction {
                            block_id,
                            action: EmbedToolbarAction::Edit,
                        },
                        win,
                        cx,
                    );
                }
            }
            EdgelessElementAction::MediaInfo => {
                self.edgeless.authoring.open_sub_menu = None;
                self.set_doc_panel_tab(Some(DocPanelTab::Info), cx);
            }
            EdgelessElementAction::MediaReload => {
                self.apply_edgeless_media_reload(node, &block_id, cx);
            }
            EdgelessElementAction::MediaReplace => {
                if matches!(&node.content, BlockContent::Attachment { .. }) {
                    self.dismiss_edgeless_element_popovers();
                    self.trigger_attachment_replace_picker(block_id, cx);
                }
            }
            EdgelessElementAction::MediaDownload => {
                self.edgeless.authoring.open_sub_menu = None;
                self.download_media_block(&block_id, cx);
            }
            _ => {}
        }
    }

    fn apply_canvas_card_scale(
        &mut self,
        node: &BlockNode,
        scale: f64,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let Some((rule, [x, y, width, height])) = (|| {
            let rule = CanvasCardScale::for_block(node)?;
            let raw = node.props.get("prop:xywh")?.as_str()?;
            let frame = serde_json::from_str::<[f64; 4]>(raw).ok()?;
            Some((rule, frame))
        })() else {
            return;
        };
        if !(scale > 0.0 && scale <= 4.0) {
            return;
        }
        let (w, h, stored_scale) = match rule {
            CanvasCardScale::Style { width, height } => {
                (f64::from(width) * scale, f64::from(height) * scale, None)
            }
            CanvasCardScale::Stored(previous) if previous != scale => {
                let ratio = scale / previous;
                (width * ratio, height * ratio, Some(scale))
            }
            CanvasCardScale::Stored(_) => return,
        };
        if ![w as f32, h as f32]
            .into_iter()
            .all(|dimension| dimension > 0.0 && dimension.is_finite())
            || ((w, h) == (width, height) && stored_scale.is_none())
        {
            return;
        }
        let block_id = &node.id;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, |page| {
                page.set_block_prop(
                    block_id,
                    "prop:xywh",
                    SessionValue::Any(Any::String(format!("[{x},{y},{w},{h}]"))),
                    now_ms,
                )?;
                if let Some(scale) = stored_scale {
                    page.set_block_prop(
                        block_id,
                        "prop:scale",
                        SessionValue::Any(Any::Float64(scale.into())),
                        now_ms,
                    )?;
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
        }
    }

    fn apply_edgeless_media_toggle_view(
        &mut self,
        snapshot: &PageSnapshot,
        node: &BlockNode,
        single: &super::SpatialItemInfo,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) {
        let block_id = node.id.clone();
        match &node.content {
            BlockContent::Attachment {
                name,
                mime_type,
                source_id,
                ..
            } => {
                let cur = node
                    .props
                    .get("prop:embed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let next = !cur;
                if next {
                    let can_embed = !source_id.is_empty()
                        && (blocksuite_playground_doc::read::is_pdf_attachment(name, mime_type)
                            || (blocksuite_playground_doc::read::is_audio_attachment(
                                name, mime_type,
                            ) && crate::block_flow::has_audio_playback_host()));
                    if !can_embed {
                        return;
                    }
                } else {
                    self.stop_audio_block(&block_id);
                }
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        page.set_block_prop(
                            &block_id,
                            "prop:embed",
                            SessionValue::Any(if next { Any::True } else { Any::False }),
                            now_ms,
                        )?;
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(c) = commit {
                    self.did_edgeless_doc_commit(c, cx);
                }
            }
            // BlockSuite `convertToEmbed` and `convertToCard`: a card of the style size at any
            // scale. The view that the switch wrote becomes the canvas card view.
            BlockContent::EmbedLinkedDoc { page_id, .. }
            | BlockContent::EmbedSyncedDoc { page_id, .. } => {
                let view = match node.content {
                    BlockContent::EmbedLinkedDoc { .. } => DocCanvasView::Synced,
                    _ => DocCanvasView::Linked,
                };
                let (spec, (w, h)) = view.card(page_id);
                let frame = [single.rect.x, single.rect.y, w, h].map(f64::from);
                if self.replace_canvas_media_block(snapshot, node, spec, frame, None, now_ms, cx) {
                    self.prefer_doc_canvas_view(view, cx);
                }
            }
            BlockContent::Bookmark {
                url,
                title,
                description,
                caption,
            } => {
                let Some(kind) = embed_view_kind_for_url(url) else {
                    return;
                };
                let style = embed_view_style(kind);
                let spec = BlockSpec::ExternalEmbed {
                    kind,
                    url: url.clone(),
                    title: title.clone(),
                    description: description.clone(),
                    html: None,
                    caption: caption.clone(),
                };
                let frame = standard_frame(single, node, style.unwrap_or("video"));
                self.replace_canvas_media_block(snapshot, node, spec, frame, style, now_ms, cx);
            }
            BlockContent::ExternalEmbed {
                url,
                title,
                description,
                ..
            } => {
                let spec = BlockSpec::Bookmark {
                    url: url.clone(),
                    title: title.clone(),
                    description: description.clone(),
                };
                let frame = standard_frame(single, node, "horizontal");
                self.replace_canvas_media_block(snapshot, node, spec, frame, None, now_ms, cx);
            }
            _ => {}
        }
    }

    /// Replace a canvas block by `spec` at `frame` in one undo step, keeping its z-index, caption,
    /// and linked-doc `params`, and its rotation and scale unless `spec` is a document card,
    /// select the new block, and return whether the document changed.
    #[allow(clippy::too_many_arguments)]
    fn replace_canvas_media_block(
        &mut self,
        snapshot: &PageSnapshot,
        node: &BlockNode,
        spec: BlockSpec,
        frame: [f64; 4],
        style: Option<&str>,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(parent_id) = find_parent_block_id(snapshot, &node.id) else {
            return false;
        };
        let old_id = node.id.clone();
        let fresh_id = self.fresh_block_id();
        let index = node
            .props
            .get("prop:index")
            .and_then(|v| v.as_str())
            .unwrap_or("a0")
            .to_string();
        let caption = caption_of(node);
        // A new document card takes only the reference of the old one: BlockSuite
        // `cloneReferenceInfoWithoutAliases` keeps `pageId` and `params`.
        let keys: &[&str] = match &spec {
            BlockSpec::EmbedLinkedDoc { .. } | BlockSpec::EmbedSyncedDoc { .. } => &["prop:params"],
            _ => &["prop:rotate", "prop:scale", "prop:params"],
        };
        let carried: Vec<(&str, SessionValue)> = keys
            .iter()
            .copied()
            .filter_map(|key| Some((key, json_to_session_value(node.props.get(key)?))))
            .chain(style.map(|s| ("prop:style", SessionValue::Any(Any::String(s.to_string())))))
            .collect();
        let fresh_clone = fresh_id.clone();
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.add_block(&fresh_clone, spec, Some(&parent_id), None, now_ms)?;
                page.set_block_xywh(&fresh_clone, frame, now_ms)?;
                page.set_block_index(&fresh_clone, &index, now_ms)?;
                for &(key, ref value) in &carried {
                    page.set_block_prop(&fresh_clone, key, value.clone(), now_ms)?;
                }
                if !caption.is_empty() {
                    page.set_block_caption(&fresh_clone, &caption, now_ms)?;
                }
                page.delete_block_subtree(&parent_id, &old_id, now_ms)?;
                Ok(())
            })
            .ok()
            .flatten()
        });
        let Some(c) = commit else {
            return false;
        };
        self.did_edgeless_doc_commit(c, cx);
        self.edgeless.authoring.selection.clear();
        self.edgeless.authoring.selection.insert(fresh_id);
        true
    }

    fn apply_edgeless_media_reload(
        &mut self,
        node: &BlockNode,
        block_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.edgeless.authoring.open_sub_menu = None;
        if matches!(&node.content, BlockContent::Attachment { .. }) {
            self.reload_attachment(block_id, cx);
            cx.notify();
            return;
        }
        if matches!(
            &node.content,
            BlockContent::Bookmark { .. } | BlockContent::ExternalEmbed { .. }
        ) {
            self.reload_link_preview_block(block_id, cx);
            cx.notify();
            return;
        }
        let source_id = match &node.content {
            BlockContent::Image { source_id, .. } if !source_id.is_empty() => {
                Some(source_id.clone())
            }
            _ => None,
        };
        if let Some(sid) = source_id {
            self.blob_fetches.remove(&sid);
            if let Some(bytes) = self.state.blobs.get(&sid).cloned() {
                self.images.reload_from_bytes(sid, &bytes);
            } else {
                self.images.remove(&sid);
                if let Some(room) = &self.room {
                    self.blob_fetches.insert(
                        sid.clone(),
                        BlobFetchState {
                            in_flight: true,
                            ..BlobFetchState::default()
                        },
                    );
                    self.images.insert(sid.clone(), ImageSlot::Loading(None));
                    room.link.send(RoomCommand::FetchBlob(sid));
                }
            }
        }
        self.env_rev = self.env_rev.wrapping_add(1);
        cx.notify();
    }
}
