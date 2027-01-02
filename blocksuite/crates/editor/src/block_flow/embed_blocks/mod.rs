//! Layout and paint builders for read-only embedded and reference blocks:
//! `affine:embed-linked-doc`, `affine:embed-synced-doc`, and `affine:surface-ref`, plus the
//! external embed cards in `external`.
//!
//! Strictly zero internal IDs (`doc:...`, `affine:frame`, `frame-...`) on card surfaces and
//! strictly zero CRDT writeback.

mod external;
mod synced_deleted;
mod vertical;

pub(super) use synced_deleted::synced_doc_state_signature;
use vertical::VERTICAL_BANNER_SPACE;
pub(super) use vertical::vertical_preview_nodes;

use std::{borrow::Cow, collections::BTreeSet, rc::Rc};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot};

use crate::{
    directory::{DocLinkIcon, EditorDocId, EditorDocMode},
    i18n::{self, Key, Locale},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    BlockBody, CARD_BLOCK_MARGIN, EmbedCardState, FlowKind, FlowPass, FlowRect, FormFactor,
    InlineAlign, InlineStyle, Prim, bookmark_block::host_name, embed_card_size,
    inline::truncate_to_width,
};

pub(super) const MAX_SYNCED_RECURSION_DEPTH: usize = 2;

pub(super) fn synced_preview_nodes(snapshot: &PageSnapshot) -> Vec<&BlockNode> {
    let Some(root) = &snapshot.root else {
        return Vec::new();
    };
    let mut nodes = Vec::new();
    for child in &root.children {
        if child.is_edgeless_only() {
            continue;
        }
        match &child.content {
            BlockContent::Note { hidden: true, .. } => continue,
            BlockContent::Note { .. } => nodes.extend(&child.children),
            _ => nodes.push(child),
        }
    }
    nodes
}

/// Howard Hinnant's `civil_from_days` algorithm: converts days since `1970-01-01` to `(year, month, day)`.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

/// Formats a Unix millisecond timestamp into `"Updated YYYY-MM-DD HH:MM"` in the host's local
/// timezone offset (`utc_offset_minutes` east of UTC), matching `0.27.5` `embed-linked-doc-block.ts`
/// with zero host wall-clock calls.
fn format_updated_local_datetime(
    ms: i64,
    utc_offset_minutes: i32,
    locale: Locale,
) -> Option<String> {
    if ms <= 0 {
        return None;
    }
    let local_ms = ms.saturating_add(i64::from(utc_offset_minutes) * 60_000);
    let days = local_ms.div_euclid(86_400_000);
    let rem_ms = local_ms.rem_euclid(86_400_000);
    let (year, m, d) = civil_from_days(days);
    let hh = rem_ms / 3_600_000;
    let mm = (rem_ms % 3_600_000) / 60_000;
    let date = format!("{year:04}-{m:02}-{d:02} {hh:02}:{mm:02}");
    Some(i18n::editor_embed_linked_doc_updated(locale, &date))
}

fn extract_snapshot_snippet(snapshot: &PageSnapshot) -> String {
    let Some(root) = &snapshot.root else {
        return String::new();
    };
    let mut parts = Vec::new();
    for node in root.walk() {
        let text = match &node.content {
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                text.plain.trim()
            }
            BlockContent::Callout { text, .. } => text.plain.trim(),
            BlockContent::Code { text, .. } => text.trim(),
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
}

impl FlowPass<'_> {
    pub(super) fn effective_embed_state(&self, block_id: &str) -> EmbedCardState {
        let raw = self.embed_states.get(block_id).copied().unwrap_or_default();
        if self.embeds_shielded && raw == EmbedCardState::Active {
            EmbedCardState::Shielded
        } else {
            raw
        }
    }

    pub(super) fn embed_linked_doc_body(
        &mut self,
        node: &BlockNode,
        page_id: &str,
        card_style: Option<&str>,
        caption: &str,
        width: f32,
    ) -> BlockBody {
        let block_id = &node.id;
        let doc_id = EditorDocId::from(page_id);
        let preview = self
            .input
            .doc_directory
            .and_then(|dir| dir.doc_preview(&doc_id));
        let title_from_directory = match &preview {
            Some(p) => Some(p.title.as_str()).filter(|s| !s.trim().is_empty()),
            None => self
                .input
                .page_titles
                .get(page_id)
                .map(String::as_str)
                .filter(|s| !s.trim().is_empty()),
        };
        let alias = |key| {
            node.props
                .get(key)
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
        };
        let resolved_title = alias("prop:title")
            .or(title_from_directory)
            .unwrap_or(Key::EditorCommonUntitled.t(self.input.locale));
        let params = node.props.get("prop:params");
        let param = |key| params.and_then(|p| p.get(key));
        let links_to_node = param("mode")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|mode| !mode.is_empty())
            && (["blockIds", "elementIds"].into_iter().any(|key| {
                param(key)
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|ids| !ids.is_empty())
            }) || ["databaseId", "databaseRowId"].into_iter().any(|key| {
                param(key)
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|id| !id.is_empty())
            }));
        let display = self
            .input
            .doc_directory
            .and_then(|dir| dir.doc_display(&doc_id));
        let icon = DocLinkIcon::resolve(
            alias("prop:title").is_some(),
            links_to_node,
            display.unwrap_or_default(),
        );

        let vertical = card_style == Some("vertical");
        let vertical_card = vertical
            .then(|| self.vertical_card(&doc_id, preview.as_ref(), alias("prop:description")));
        let snippet: Option<Cow<'_, str>> = (card_style != Some("list") && !vertical)
            .then(|| {
                alias("prop:description")
                    .map(Cow::Borrowed)
                    .or_else(|| preview.as_ref().map(|p| Cow::Borrowed(p.snippet.trim())))
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        self.input
                            .doc_directory
                            .and_then(|dir| dir.doc_snapshot(&doc_id))
                            .map(|snap| Cow::<str>::Owned(extract_snapshot_snippet(&snap)))
                            .filter(|s| !s.is_empty())
                    })
            })
            .flatten();
        let date_label = preview
            .as_ref()
            .filter(|_| !vertical_card.as_ref().is_some_and(|c| c.deleted))
            .and_then(|p| {
                format_updated_local_datetime(
                    p.updated_at_ms,
                    self.input.utc_offset_for(p.updated_at_ms),
                    self.input.locale,
                )
            });

        let inline = card_style.is_none();
        let card_style = card_style.unwrap_or_default();
        let inline_footer_y: f32 = 38.0 + if snippet.is_some() { 20.0 } else { 0.0 };
        let inline_h =
            (inline_footer_y + if date_label.is_some() { 28.0 } else { 10.0 }).max(52.0_f32);
        let (standard_w, card_h) =
            embed_card_size(card_style).unwrap_or((width, if inline { inline_h } else { 80.0 }));
        let compact = card_style == "list";
        let cube = card_style == "cube";
        // A `vertical` card fills its container like every other style
        // (`embed-block-element.ts:96-104`, `width: 100%`).
        let card_w = if cube { width.min(standard_w) } else { width };
        let content_top = if vertical_card.as_ref().is_some_and(|c| c.has_banner()) {
            VERTICAL_BANNER_SPACE
        } else {
            0.0
        };
        let pad: f32 = 12.0;
        let inner_w = if inline {
            (width - 52.0).max(40.0)
        } else {
            (card_w - 2.0 * pad).max(1.0)
        };
        let footer_y = if inline {
            inline_footer_y
        } else if compact {
            (card_h - 20.0) / 2.0
        } else {
            card_h - pad - 20.0
        };
        let date_w = if compact && date_label.is_some() {
            204.0_f32.min(inner_w / 2.0)
        } else {
            inner_w
        };
        let title_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_sm_px,
            600.0,
            self.palette.text_primary,
        );
        let (title_x, title_y, title_w, title_h) = if inline {
            (pad + 26.0, pad, inner_w, 22.0)
        } else if cube {
            (pad, pad + 20.0, inner_w, 44.0)
        } else {
            let date_space = if compact && date_label.is_some() {
                date_w + 8.0
            } else {
                0.0
            };
            (
                pad + 24.0,
                if compact {
                    (card_h - 22.0) / 2.0
                } else {
                    content_top + pad
                },
                (inner_w - 24.0 - date_space).max(1.0),
                22.0,
            )
        };
        let truncated;
        let title_text = if cube {
            resolved_title
        } else {
            truncated = truncate_to_width(self.window, resolved_title, &title_style, title_w);
            truncated.text.as_ref()
        };
        let mut prims = vec![
            Prim::Quad {
                rect: FlowRect::new(0.0, 0.0, card_w, card_h),
                // A deleted document's card takes the secondary background (`styles.ts:220-223`).
                fill: Some(if vertical_card.as_ref().is_some_and(|c| c.deleted) {
                    self.palette.background_secondary
                } else {
                    self.palette.background
                }),
                border: Some(self.palette.card_border),
                radius: 8.0,
                dashed: false,
            },
            Prim::Icon {
                rect: if inline {
                    FlowRect::new(pad, 14.0, 18.0, 18.0)
                } else {
                    FlowRect::new(pad, if cube { pad } else { title_y + 3.0 }, 16.0, 16.0)
                },
                icon: IconPaint::from_def(icon.def()),
                color: self.palette.brand,
            },
            Prim::Text {
                x: title_x,
                y: title_y,
                layout: self.plain_inline(
                    title_text,
                    title_style,
                    title_w,
                    22.0,
                    InlineAlign::Left,
                ),
                clip: (!inline).then(|| FlowRect::new(title_x, title_y, title_w, title_h)),
            },
        ];

        if let Some(card) = &vertical_card {
            // Match JS `0.27.5` `embed-linked-doc-block.ts` + `referenceToNode`:
            // only node/database references read `params.mode`; whole-doc links always follow the
            // target document's primary `display.mode`.
            let target_edgeless = if links_to_node {
                param("mode")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|mode| mode == "edgeless")
            } else {
                display.unwrap_or_default().mode == EditorDocMode::Edgeless
            };
            if let Some(banner) =
                self.vertical_banner_prim(card, target_edgeless, card_w, pad, inner_w)
            {
                prims.push(banner);
            }
            // The note area grows between the title row and the date row, 4px from each
            // (`styles.ts:27-36`, `gap: 4px`).
            let y = title_y + 26.0;
            let bottom = date_label.as_ref().map_or(card_h - pad, |_| footer_y - 4.0);
            let area = FlowRect::new(pad, y, inner_w, (bottom - y).max(0.0));
            prims.extend(self.vertical_note_prims(card, area));
        }
        if !cube && let Some(snippet) = snippet.as_deref() {
            let y = title_y + 26.0;
            let bottom = date_label.as_ref().map_or(card_h - pad, |_| footer_y);
            let clip_h = (bottom - y).clamp(0.0, 40.0);
            let style = InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                400.0,
                self.palette.text_secondary,
            );
            let truncated;
            let (x, text, line_h) = if inline {
                truncated = truncate_to_width(self.window, snippet, &style, inner_w);
                (title_x, truncated.text.as_ref(), 18.0)
            } else {
                (pad, snippet, 20.0)
            };
            prims.push(Prim::Text {
                x,
                y,
                layout: self.plain_inline(text, style, inner_w, line_h, InlineAlign::Left),
                clip: (!inline).then(|| FlowRect::new(x, y, inner_w, clip_h)),
            });
        }
        if let Some(date_text) = date_label.as_deref() {
            // The `vertical` date row is `font-xs` in the secondary text color (`styles.ts:152-167`).
            let style = if vertical {
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    400.0,
                    self.palette.text_secondary,
                )
            } else {
                InlineStyle::new(FONT_SANS, 11.0, 400.0, self.palette.placeholder)
            };
            let truncated;
            let label = if inline {
                date_text
            } else {
                truncated = truncate_to_width(self.window, date_text, &style, date_w);
                truncated.text.as_ref()
            };
            let (x, align) = if inline {
                (title_x, InlineAlign::Left)
            } else if compact {
                (card_w - pad - date_w, InlineAlign::Right)
            } else {
                (pad, InlineAlign::Left)
            };
            prims.push(Prim::Text {
                x,
                y: footer_y,
                layout: self.plain_inline(
                    label,
                    style,
                    date_w,
                    if inline { 16.0 } else { 20.0 },
                    align,
                ),
                clip: None,
            });
        }

        let mut body = BlockBody {
            kind: FlowKind::EmbedLinkedDoc,
            deleted_embed_card: false,
            width,
            height: card_h,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: ui::SharedString::from(resolved_title),
            prims,
            text: None,
            prefix: None,
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        };
        self.push_caption(block_id, &mut body, caption);
        body
    }

    pub(super) fn embed_synced_doc_body(
        &mut self,
        block_id: &str,
        page_id: &str,
        caption: &str,
        width: f32,
    ) -> BlockBody {
        let doc_id = EditorDocId::from(page_id);
        let preview = self
            .input
            .doc_directory
            .and_then(|dir| dir.doc_preview(&doc_id));
        let title_from_metadata = match &preview {
            Some(p) => Some(p.title.as_str()).filter(|s| !s.trim().is_empty()),
            None => self
                .input
                .page_titles
                .get(page_id)
                .map(String::as_str)
                .filter(|s| !s.trim().is_empty()),
        };

        if self.is_synced_doc_deleted(&doc_id) {
            let deleted_title = title_from_metadata.unwrap_or_else(|| {
                if preview.is_some() {
                    Key::EditorCommonUntitled.t(self.input.locale)
                } else {
                    Key::EditorReferenceDeletedPage.t(self.input.locale)
                }
            });
            return self.embed_synced_doc_deleted_body(
                block_id,
                &doc_id,
                deleted_title,
                caption,
                width,
            );
        }

        let resolved_title =
            title_from_metadata.unwrap_or(Key::EditorCommonUntitled.t(self.input.locale));

        // Match `0.27.5` `embed-synced-doc-block/styles.ts` Page mode:
        // transparent background, no permanent border or 3px blue bar, header hidden at rest
        // (hover border is painted by `Overlays::page_layer` when hovered), and full read-only
        // body blocks without any 6-block truncation (`MAX_SYNCED_RECURSION_DEPTH = 2` guards cycles).
        let mut prims = Vec::new();
        let mut visited: BTreeSet<String> = self.visited_embeds.clone();
        visited.insert(self.input.snapshot.doc_id.clone());
        let pad_y = 6.0;
        let mut content_y = pad_y;
        let mut rendered_any = false;
        let mut loaded_empty_doc = false;
        let is_cycle = visited.contains(page_id);
        let depth_exceeded = self.embed_depth >= MAX_SYNCED_RECURSION_DEPTH;
        if !depth_exceeded
            && !is_cycle
            && let Some(target_snap) = self
                .input
                .doc_directory
                .and_then(|dir| dir.doc_snapshot(&doc_id))
            && target_snap.root.is_some()
        {
            visited.insert(page_id.to_string());
            let preview_nodes: Vec<_> = synced_preview_nodes(&target_snap)
                .into_iter()
                .cloned()
                .collect();
            if preview_nodes.is_empty() {
                loaded_empty_doc = true;
            } else {
                let nested_w = width.max(60.0);
                let mut nested_flow = super::BlockFlow::new();
                let nested_input = super::FlowInput {
                    typography: self.input.typography.clone(),
                    snapshot: &target_snap,
                    width: nested_w,
                    theme: self.input.theme,
                    page_titles: self.input.page_titles,
                    images: self.input.images,
                    pdf_previews: None,
                    doc_directory: self.input.doc_directory,
                    equation_draft: None,
                    env_rev: self.input.env_rev,
                    direction: self.direction,
                    locale: self.input.locale,
                    form_factor: self.input.form_factor,
                    default_code_line_numbers: self.input.default_code_line_numbers,
                    utc_offset_minutes: self.input.utc_offset_minutes,
                    utc_offset_at: self.input.utc_offset_at,
                };
                let nested = nested_flow.layout_nodes_nested(
                    &preview_nodes,
                    &nested_input,
                    self.window,
                    self.embed_depth + 1,
                    visited,
                );
                // Drop the nested cache first so each body has one owner and moves out uncloned.
                drop(nested_flow);
                prims.reserve(nested.blocks.iter().map(|b| b.body.prim_count()).sum());
                for block in nested.blocks {
                    let (dx, dy) = (block.x, content_y + block.y);
                    for mut prim in Rc::unwrap_or_clone(block.body).into_prims() {
                        translate_prim_in_place(&mut prim, dx, dy);
                        prims.push(prim);
                    }
                }
                content_y += nested.height;
                rendered_any = true;
            }
        }

        if !rendered_any {
            if is_cycle || depth_exceeded {
                let notice = if is_cycle {
                    Key::EditorSyncedDocCircularReference.t(self.input.locale)
                } else {
                    Key::EditorSyncedDocDepthLimit.t(self.input.locale)
                };
                let box_h = 44.0;
                prims.push(Prim::Quad {
                    rect: FlowRect::new(0.0, content_y, width, box_h),
                    fill: Some(self.palette.background_secondary),
                    border: Some(self.palette.divider),
                    radius: 8.0,
                    dashed: true,
                });
                let notice_style = InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    500.0,
                    self.palette.text_secondary,
                );
                prims.push(Prim::Text {
                    x: 12.0,
                    y: content_y + 12.0,
                    layout: self.plain_inline(
                        notice,
                        notice_style,
                        (width - 24.0).max(40.0),
                        20.0,
                        InlineAlign::Left,
                    ),
                    clip: None,
                });
                content_y += box_h;
            } else {
                let fallback = preview
                    .as_ref()
                    .map(|p| p.snippet.trim())
                    .filter(|s| !s.is_empty())
                    .or(loaded_empty_doc.then_some(Key::EditorSyncedDocEmpty.t(self.input.locale)))
                    .unwrap_or(resolved_title);
                let empty_style = InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_sm_px,
                    400.0,
                    self.palette.text_secondary,
                );
                prims.push(Prim::Text {
                    x: 0.0,
                    y: content_y + 10.0,
                    layout: self.plain_inline(
                        fallback,
                        empty_style,
                        width.max(40.0),
                        22.0,
                        InlineAlign::Left,
                    ),
                    clip: None,
                });
                content_y += 38.0;
            }
        }

        let card_h = (content_y + pad_y).max(44.0);

        let mut body = BlockBody {
            kind: FlowKind::EmbedSyncedDoc,
            deleted_embed_card: false,
            width,
            height: card_h,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: ui::SharedString::from(resolved_title),
            prims,
            text: None,
            prefix: None,
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        };
        self.push_caption(block_id, &mut body, caption);
        body
    }
}

fn translate_prim_in_place(prim: &mut Prim, dx: f32, dy: f32) {
    match prim {
        Prim::Quad { rect, .. }
        | Prim::DotGrid { rect, .. }
        | Prim::Icon { rect, .. }
        | Prim::Chevron { rect, .. }
        | Prim::Surface { rect, .. } => *rect = rect.translated(dx, dy),
        Prim::ScaledNote(note) => note.clip = note.clip.translated(dx, dy),
        Prim::ScaledEdgelessText(text) => text.clip = text.clip.translated(dx, dy),
        Prim::Image { rect, clip, .. } => {
            *rect = rect.translated(dx, dy);
            if let Some(r) = clip {
                *r = r.translated(dx, dy);
            }
        }
        Prim::Text { x, y, clip, .. } | Prim::Rich { x, y, clip, .. } => {
            *x += dx;
            *y += dy;
            if let Some(r) = clip {
                *r = r.translated(dx, dy);
            }
        }
        Prim::CodeLine { x, y, clip, .. } => {
            *x += dx;
            *y += dy;
            *clip = clip.translated(dx, dy);
        }
        Prim::AudioBody(audio) => {
            audio.controls = audio.controls.translated(dx, dy);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_updated_local_datetime_handles_positive_negative_and_epoch_boundaries() {
        assert_eq!(format_updated_local_datetime(0, 0, Locale::En), None);
        assert_eq!(format_updated_local_datetime(-100, 480, Locale::En), None);
        // 2026-11-26 14:30:00 UTC == 1_795_703_400_000 ms
        assert_eq!(
            format_updated_local_datetime(1_795_703_400_000, 0, Locale::En).as_deref(),
            Some("Updated 2026-11-26 14:30")
        );
        assert_eq!(
            format_updated_local_datetime(1_795_703_400_000, 480, Locale::En).as_deref(),
            Some("Updated 2026-11-26 22:30")
        );
        assert_eq!(
            format_updated_local_datetime(1_795_703_400_000, 600, Locale::En).as_deref(),
            Some("Updated 2026-11-27 00:30")
        );
        assert_eq!(
            format_updated_local_datetime(1_795_703_400_000, -300, Locale::En).as_deref(),
            Some("Updated 2026-11-26 09:30")
        );
    }

    #[test]
    fn page_linked_doc_switches_between_horizontal_preview_and_compact_list() {
        let mut dir = crate::directory::InMemoryDocDirectory::with_namespace("test");
        let target_id = EditorDocId::from("doc:multiline");
        dir.upsert_preview(
            target_id,
            crate::directory::EditorDocPreview {
                title: "Service Contract\nLine Two".into(),
                snippet: "First line\r\nSecond line\nThird line".into(),
                updated_at_ms: 1_795_703_400_000,
                revision: 1,
            },
        );
        let embed = BlockNode {
            id: "embed-1".into(),
            flavour: "affine:embed-linked-doc".into(),
            version: Some(1),
            props: std::collections::BTreeMap::new(),
            content: BlockContent::EmbedLinkedDoc {
                page_id: "doc:multiline".into(),
                style: "horizontal".into(),
                caption: String::new(),
            },
            children: Vec::new(),
        };
        let note = BlockNode {
            id: "note-1".into(),
            flavour: "affine:note".into(),
            version: Some(1),
            props: std::collections::BTreeMap::new(),
            content: BlockContent::Note {
                display_mode: blocksuite_playground_doc::read::NoteDisplayMode::Both,
                xywh: "[0,0,800,100]".into(),
                background: serde_json::Value::Null,
                hidden: false,
            },
            children: vec![embed],
        };
        let mut snap = PageSnapshot {
            doc_id: "doc:host".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "page-1".into(),
                flavour: "affine:page".into(),
                version: Some(2),
                props: std::collections::BTreeMap::new(),
                content: BlockContent::Page {
                    title: blocksuite_playground_doc::read::RichText::default(),
                },
                children: vec![note],
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let platform = ui::HeadlessPlatform::new(800, 400, 1.0);
        let _ = ui::Application::with_platform(platform).run_embedded(move |cx| {
            use ui::AppContext as _;
            crate::register_bundled_fonts(cx).unwrap();
            let window = cx
                .open_window(ui::WindowOptions::default(), |_, cx| cx.new(|_| ui::Empty))
                .unwrap();
            let _ = window.update(cx, |_, window, _| {
                let mut flow = crate::block_flow::BlockFlow::new();
                let titles = std::collections::BTreeMap::new();
                let images = std::collections::HashMap::new();
                for (style, height, expected_alignment) in [
                    ("horizontal", 86.0, InlineAlign::Left),
                    ("list", 46.0, InlineAlign::Right),
                    ("horizontal", 86.0, InlineAlign::Left),
                ] {
                    let embed = &mut snap.root.as_mut().unwrap().children[0].children[0];
                    let BlockContent::EmbedLinkedDoc { style: current, .. } = &mut embed.content
                    else {
                        unreachable!();
                    };
                    *current = style.into();
                    embed.props.insert("prop:style".into(), style.into());
                    let input = crate::block_flow::FlowInput {
                        typography: Default::default(),
                        snapshot: &snap,
                        width: 600.0,
                        theme: crate::theme::PlaygroundTheme::Light,
                        page_titles: &titles,
                        images: &images,
                        pdf_previews: None,
                        doc_directory: Some(&dir),
                        equation_draft: None,
                        env_rev: 1,
                        direction: ui::Direction::Ltr,
                        locale: ui_i18n::Locale::En,
                        form_factor: crate::capabilities::FormFactor::Desktop,
                        default_code_line_numbers: None,
                        utc_offset_minutes: 0,
                        utc_offset_at: None,
                    };
                    let layout = flow.layout(&input, window);
                    let blk = layout.block("embed-1").expect("embed block");
                    assert_eq!(blk.body.height, height, "{style}");
                    let text: Vec<_> = blk
                        .body
                        .prims
                        .iter()
                        .filter_map(|prim| match prim {
                            Prim::Text { x, layout, .. } => Some((*x, layout)),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(text.len(), if style == "list" { 2 } else { 3 });
                    assert!(text[0].1.pieces[0].shaped.text.starts_with("Service"));
                    let (date_x, date) = text.last().unwrap();
                    assert!(date.pieces[0].shaped.text.starts_with("Updated"));
                    assert_eq!(date.align, expected_alignment);
                    if style == "list" {
                        assert!(*date_x > text[0].0);
                    } else {
                        assert!(text[1].1.pieces[0].shaped.text.starts_with("First"));
                    }
                }
            });
        });
    }

    #[test]
    fn embed_synced_doc_inline_self_reference_prefers_directory_and_tracks_rename() {
        use std::sync::Arc;

        use blocksuite_playground_doc::read::{NoteDisplayMode, RichText};
        use y_octo::{Any, TextDeltaOp, TextInsert};

        use crate::directory::{
            EditorDocId, EditorDocMode, EditorDocPreview, EditorDocSummary, InMemoryDocDirectory,
            WorkspaceDocDirectory as _,
        };

        let mut dir = InMemoryDocDirectory::new();
        let host_id = EditorDocId::new("doc-sync");
        let arch_id = EditorDocId::new("doc-arch");
        dir.upsert(EditorDocSummary {
            id: host_id.clone(),
            title: "Offline Sync Protocol v1".into(),
            mode: EditorDocMode::Edgeless,
            updated_at_ms: 1_000,
        });
        dir.upsert_preview(
            host_id.clone(),
            EditorDocPreview {
                title: "Offline Sync Protocol v1".into(),
                snippet: String::new(),
                updated_at_ms: 1_000,
                revision: 1,
            },
        );
        dir.upsert(EditorDocSummary {
            id: arch_id.clone(),
            title: "AFFiNE Desktop Shell Architecture".into(),
            mode: EditorDocMode::Page,
            updated_at_ms: 1_000,
        });

        let mut ref_obj = y_octo::AHashMap::default();
        ref_obj.insert("type".to_string(), Any::String("LinkedPage".to_string()));
        ref_obj.insert("pageId".to_string(), Any::String("doc-sync".to_string()));
        let mut ref_attrs = std::collections::BTreeMap::new();
        ref_attrs.insert("reference".to_string(), Any::Object(Box::new(ref_obj)));

        let ref_paragraph = BlockNode {
            id: "arch-p1".into(),
            flavour: "affine:paragraph".into(),
            version: Some(1),
            props: std::collections::BTreeMap::new(),
            content: BlockContent::Paragraph {
                kind: blocksuite_playground_doc::schema::ParagraphType::Text,
                text: RichText {
                    plain: "Reference:  ".into(),
                    delta: vec![
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text("Reference: ".into()),
                            format: None,
                        },
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text(" ".into()),
                            format: Some(ref_attrs),
                        },
                    ],
                },
                collapsed: false,
                text_align: None,
            },
            children: Vec::new(),
        };
        let arch_snap = PageSnapshot {
            doc_id: "doc-arch".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "arch-page".into(),
                flavour: "affine:page".into(),
                version: Some(2),
                props: std::collections::BTreeMap::new(),
                content: BlockContent::Page {
                    title: RichText::default(),
                },
                children: vec![BlockNode {
                    id: "arch-note".into(),
                    flavour: "affine:note".into(),
                    version: Some(1),
                    props: std::collections::BTreeMap::new(),
                    content: BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: "[0,0,800,100]".into(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    children: vec![ref_paragraph],
                }],
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        };
        dir.upsert_snapshot(arch_id.clone(), Arc::new(arch_snap));

        let host_snap = PageSnapshot {
            doc_id: "doc-sync".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "sync-page".into(),
                flavour: "affine:page".into(),
                version: Some(2),
                props: std::collections::BTreeMap::new(),
                content: BlockContent::Page {
                    title: RichText::default(),
                },
                children: vec![BlockNode {
                    id: "sync-note".into(),
                    flavour: "affine:note".into(),
                    version: Some(1),
                    props: std::collections::BTreeMap::new(),
                    content: BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: "[0,0,800,100]".into(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    children: vec![BlockNode {
                        id: "embed-arch".into(),
                        flavour: "affine:embed-synced-doc".into(),
                        version: Some(1),
                        props: std::collections::BTreeMap::new(),
                        content: BlockContent::EmbedSyncedDoc {
                            page_id: "doc-arch".into(),
                            caption: String::new(),
                        },
                        children: Vec::new(),
                    }],
                }],
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        };

        let platform = ui::HeadlessPlatform::new(800, 400, 1.0);
        let _ = ui::Application::with_platform(platform).run_embedded(move |cx| {
            use ui::AppContext as _;
            crate::register_bundled_fonts(cx).unwrap();
            let window = cx
                .open_window(ui::WindowOptions::default(), |_, cx| cx.new(|_| ui::Empty))
                .unwrap();
            let _ = window.update(cx, |_, window, _| {
                let mut flow = crate::block_flow::BlockFlow::new();
                // Simulate a stale/empty host `page_titles` entry while the directory holds the
                // live title.
                let mut stale_titles = std::collections::BTreeMap::new();
                stale_titles.insert("doc-sync".to_string(), String::new());
                let images = std::collections::HashMap::new();

                let read_rendered_text =
                    |flow: &mut crate::block_flow::BlockFlow,
                     dir: &InMemoryDocDirectory,
                     titles: &std::collections::BTreeMap<String, String>| {
                        let input = crate::block_flow::FlowInput {
                            typography: Default::default(),
                            snapshot: &host_snap,
                            width: 600.0,
                            theme: crate::theme::PlaygroundTheme::Light,
                            page_titles: titles,
                            images: &images,
                            pdf_previews: None,
                            doc_directory: Some(dir),
                            equation_draft: None,
                            env_rev: 1,
                            direction: ui::Direction::Ltr,
                            locale: ui_i18n::Locale::En,
                            form_factor: crate::capabilities::FormFactor::Desktop,
                            default_code_line_numbers: None,
                            utc_offset_minutes: 0,
                            utc_offset_at: None,
                        };
                        let layout = flow.layout(&input, window);
                        let blk = layout.block("embed-arch").expect("embed-arch");
                        crate::block_flow::block_drawn_link_snapshot(&blk.body)
                            .1
                            .join("\n")
                    };

                let before = read_rendered_text(&mut flow, &dir, &stale_titles);
                assert!(
                    before.contains("Offline Sync Protocol v1"),
                    "expected directory title in synced embed, got: {before:?}"
                );
                assert!(
                    !before.contains("Untitled"),
                    "stale empty page_titles must not shadow directory title: {before:?}"
                );

                // Renaming the host doc updates `doc_preview` and invalidates the synced embed
                // fingerprint without bumping `env_rev`.
                dir.rename_doc_title(&host_id, "Sync Protocol v2")
                    .expect("rename");
                let after = read_rendered_text(&mut flow, &dir, &stale_titles);
                assert!(
                    after.contains("Sync Protocol v2"),
                    "expected renamed host title in synced embed, got: {after:?}"
                );
                assert!(!after.contains("Offline Sync Protocol v1"));

                // Clearing the host doc title to empty must render `Untitled` even when
                // `page_titles` still holds an older non-empty title.
                stale_titles.insert("doc-sync".to_string(), "Offline Sync Protocol v1".into());
                dir.rename_doc_title(&host_id, "").expect("clear title");
                let cleared = read_rendered_text(&mut flow, &dir, &stale_titles);
                assert!(
                    cleared.contains("Untitled"),
                    "cleared host title must render Untitled, got: {cleared:?}"
                );
                assert!(!cleared.contains("Offline Sync Protocol v1"));
                assert!(!cleared.contains("Sync Protocol v2"));
            });
        });
    }

    #[test]
    fn embed_synced_doc_deleted_and_trashed_cards_match_horizontal_thin_and_invalidate_cache() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicU8, Ordering},
        };

        use blocksuite_playground_doc::read::{NoteDisplayMode, RichText};
        use y_octo::{TextDeltaOp, TextInsert};

        use crate::directory::{
            DirectoryError, DocPresence, DocQueryPage, DocQueryRequest, EditorDocDisplay,
            EditorDocId, EditorDocMode, EditorDocPreview, EditorDocSummary, InMemoryDocDirectory,
            WorkspaceDocDirectory,
        };

        struct ToggleTrashDirectory {
            target_id: EditorDocId,
            trashed: AtomicBool,
            display_mode: AtomicU8, // 0 = None, 1 = Page, 2 = Edgeless
            preview: EditorDocPreview,
            snapshot: Arc<PageSnapshot>,
            middle_id: Option<EditorDocId>,
            middle_snapshot: Option<Arc<PageSnapshot>>,
        }

        impl WorkspaceDocDirectory for ToggleTrashDirectory {
            fn query_linked_docs(
                &self,
                _req: &DocQueryRequest,
            ) -> Result<DocQueryPage, DirectoryError> {
                Ok(DocQueryPage {
                    items: Vec::new(),
                    next_cursor: None,
                    cancelled: false,
                })
            }

            fn rename_doc_title(
                &mut self,
                id: &EditorDocId,
                _title: &str,
            ) -> Result<EditorDocSummary, DirectoryError> {
                Err(DirectoryError::NotFound(id.clone()))
            }

            fn create_linked_doc(
                &mut self,
                _title: &str,
                _mode: EditorDocMode,
                _intent_id: Option<&str>,
            ) -> Result<EditorDocSummary, DirectoryError> {
                Err(DirectoryError::Other("unsupported".into()))
            }

            fn has_create_intent(&self, _intent_id: &str) -> bool {
                false
            }

            fn is_create_intent_linked(&self, _intent_id: &str) -> bool {
                false
            }

            fn mark_create_intent_linked(&mut self, _intent_id: &str) {}

            fn mark_doc_root_registered(&mut self, _id: &EditorDocId) {}

            fn has_doc(&self, id: &EditorDocId) -> bool {
                if self.middle_id.as_ref() == Some(id) {
                    return true;
                }
                *id == self.target_id && !self.trashed.load(Ordering::Relaxed)
            }

            fn doc_presence(&self, id: &EditorDocId) -> DocPresence {
                if self.middle_id.as_ref() == Some(id) {
                    return DocPresence::Live;
                }
                if *id == self.target_id {
                    if self.trashed.load(Ordering::Relaxed) {
                        DocPresence::Deleted
                    } else {
                        DocPresence::Live
                    }
                } else {
                    DocPresence::Deleted
                }
            }

            fn doc_preview(&self, id: &EditorDocId) -> Option<EditorDocPreview> {
                (*id == self.target_id).then(|| self.preview.clone())
            }

            fn doc_display(&self, id: &EditorDocId) -> Option<EditorDocDisplay> {
                if *id != self.target_id {
                    return None;
                }
                match self.display_mode.load(Ordering::Relaxed) {
                    1 => Some(EditorDocDisplay {
                        mode: EditorDocMode::Page,
                        journal: None,
                    }),
                    2 => Some(EditorDocDisplay {
                        mode: EditorDocMode::Edgeless,
                        journal: None,
                    }),
                    _ => None,
                }
            }

            fn doc_snapshot(&self, id: &EditorDocId) -> Option<Arc<PageSnapshot>> {
                if self.middle_id.as_ref() == Some(id) {
                    return self.middle_snapshot.clone();
                }
                (*id == self.target_id && !self.trashed.load(Ordering::Relaxed))
                    .then(|| Arc::clone(&self.snapshot))
            }
        }

        let make_synced_host = |target_page_id: &str| PageSnapshot {
            doc_id: "doc:host".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "host-page".into(),
                flavour: "affine:page".into(),
                version: Some(2),
                props: std::collections::BTreeMap::new(),
                content: BlockContent::Page {
                    title: RichText::default(),
                },
                children: vec![BlockNode {
                    id: "host-note".into(),
                    flavour: "affine:note".into(),
                    version: Some(1),
                    props: std::collections::BTreeMap::new(),
                    content: BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: "[0,0,800,100]".into(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    children: vec![BlockNode {
                        id: "embed-synced-1".into(),
                        flavour: "affine:embed-synced-doc".into(),
                        version: Some(1),
                        props: std::collections::BTreeMap::new(),
                        content: BlockContent::EmbedSyncedDoc {
                            page_id: target_page_id.into(),
                            caption: String::new(),
                        },
                        children: Vec::new(),
                    }],
                }],
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        };

        let make_target_snapshot = |doc_id: &str, body_text: &str| {
            let paragraph = BlockNode {
                id: "target-p1".into(),
                flavour: "affine:paragraph".into(),
                version: Some(1),
                props: std::collections::BTreeMap::new(),
                content: BlockContent::Paragraph {
                    kind: blocksuite_playground_doc::schema::ParagraphType::Text,
                    text: RichText {
                        plain: body_text.into(),
                        delta: vec![TextDeltaOp::Insert {
                            insert: TextInsert::Text(body_text.into()),
                            format: None,
                        }],
                    },
                    collapsed: false,
                    text_align: None,
                },
                children: Vec::new(),
            };
            PageSnapshot {
                doc_id: doc_id.into(),
                surface_ref_registration: Default::default(),
                root: Some(BlockNode {
                    id: "target-page".into(),
                    flavour: "affine:page".into(),
                    version: Some(2),
                    props: std::collections::BTreeMap::new(),
                    content: BlockContent::Page {
                        title: RichText::default(),
                    },
                    children: vec![BlockNode {
                        id: "target-note".into(),
                        flavour: "affine:note".into(),
                        version: Some(1),
                        props: std::collections::BTreeMap::new(),
                        content: BlockContent::Note {
                            display_mode: NoteDisplayMode::Both,
                            xywh: "[0,0,800,100]".into(),
                            background: serde_json::Value::Null,
                            hidden: false,
                        },
                        children: vec![paragraph],
                    }],
                }),
                detached: Vec::new(),
                lookup: Default::default(),
            }
        };

        let collect_plain_texts = |body: &BlockBody| -> Vec<String> {
            body.prims
                .iter()
                .filter_map(|prim| match prim {
                    Prim::Text { layout, .. } => Some(
                        layout
                            .pieces
                            .iter()
                            .map(|p| p.shaped.text.as_ref())
                            .collect::<String>(),
                    ),
                    _ => None,
                })
                .collect()
        };

        let collect_rich_text = |body: &BlockBody| -> String {
            let mut out = String::new();
            for prim in &body.prims {
                if let Prim::Rich { layout, .. } = prim {
                    layout.append_accessibility_text(&mut out);
                }
            }
            out
        };

        let banner_clip = |body: &BlockBody| -> Option<FlowRect> {
            body.prims.iter().find_map(|prim| match prim {
                Prim::Image { clip, rect, .. } => Some(clip.unwrap_or(*rect)),
                _ => None,
            })
        };

        let card_bg = |body: &BlockBody| -> Option<ui::Hsla> {
            body.prims.iter().find_map(|prim| match prim {
                Prim::Quad { fill, .. } => *fill,
                _ => None,
            })
        };

        let platform = ui::HeadlessPlatform::new(800, 400, 1.0);
        let _ = ui::Application::with_platform(platform).run_embedded(move |cx| {
            use ui::AppContext as _;
            crate::register_bundled_fonts(cx).unwrap();
            let window = cx
                .open_window(ui::WindowOptions::default(), |_, cx| cx.new(|_| ui::Empty))
                .unwrap();
            let _ = window.update(cx, |_, window, _| {
                let empty_titles = std::collections::BTreeMap::new();
                let images = std::collections::HashMap::new();
                let palette = crate::theme::Palette::new(crate::theme::PlaygroundTheme::Light);

                let layout_with =
                    |flow: &mut crate::block_flow::BlockFlow,
                     snap: &PageSnapshot,
                     dir: Option<&dyn WorkspaceDocDirectory>,
                     width: f32,
                     direction: ui::Direction| {
                        let input = crate::block_flow::FlowInput {
                            typography: Default::default(),
                            snapshot: snap,
                            width,
                            theme: crate::theme::PlaygroundTheme::Light,
                            page_titles: &empty_titles,
                            images: &images,
                            pdf_previews: None,
                            doc_directory: dir,
                            equation_draft: None,
                            env_rev: 1,
                            direction,
                            locale: ui_i18n::Locale::En,
                            form_factor: crate::capabilities::FormFactor::Desktop,
                            default_code_line_numbers: None,
                            utc_offset_minutes: 0,
                            utc_offset_at: None,
                        };
                        flow.layout(&input, window)
                            .block("embed-synced-1")
                            .expect("embed-synced-1")
                            .body
                            .clone()
                    };
                let layout_once =
                    |flow: &mut crate::block_flow::BlockFlow,
                     snap: &PageSnapshot,
                     dir: Option<&dyn WorkspaceDocDirectory>| {
                        layout_with(flow, snap, dir, 640.0, ui::Direction::Ltr)
                    };

                // 1. Active -> trashed (only `doc_presence` flips, `doc_preview` unchanged) -> restored.
                let host_snap = make_synced_host("doc:spec");
                let toggle_dir = ToggleTrashDirectory {
                    target_id: EditorDocId::new("doc:spec"),
                    trashed: AtomicBool::new(false),
                    display_mode: AtomicU8::new(1),
                    preview: EditorDocPreview {
                        title: "Archived Spec".into(),
                        snippet: "Live body summary".into(),
                        updated_at_ms: 1_795_703_400_000,
                        revision: 3,
                    },
                    snapshot: Arc::new(make_target_snapshot("doc:spec", "Live synced paragraph")),
                    middle_id: Some(EditorDocId::new("doc:middle")),
                    middle_snapshot: Some(Arc::new(make_synced_host("doc:spec"))),
                };
                let mut flow = crate::block_flow::BlockFlow::new();
                let active_body = layout_once(&mut flow, &host_snap, Some(&toggle_dir));
                assert_eq!(collect_rich_text(&active_body), "Live synced paragraph");
                assert!(banner_clip(&active_body).is_none());

                // Move target doc to trash without changing `doc_preview` or `env_rev`.
                toggle_dir.trashed.store(true, Ordering::Relaxed);
                let trashed_cached = layout_once(&mut flow, &host_snap, Some(&toggle_dir));
                let mut cold_flow = crate::block_flow::BlockFlow::new();
                let trashed_cold = layout_once(&mut cold_flow, &host_snap, Some(&toggle_dir));
                for (label, body) in [("cached", &trashed_cached), ("cold", &trashed_cold)] {
                    assert_eq!(body.height, 80.0, "{label}: deleted card must be 80px tall");
                    assert_eq!(
                        card_bg(body),
                        Some(palette.background_secondary),
                        "{label}: deleted card must use background_secondary"
                    );
                    let texts = collect_plain_texts(body);
                    assert!(
                        texts.iter().any(|t| t.contains("Archived Spec")),
                        "{label}: expected preserved title, got {texts:?}"
                    );
                    assert!(
                        texts.iter().any(|t| t == "This linked doc is deleted."),
                        "{label}: expected deleted notice, got {texts:?}"
                    );
                    assert!(
                        !texts.iter().any(|t| t.starts_with("Updated")),
                        "{label}: deleted card must hide date row, got {texts:?}"
                    );
                    assert!(
                        collect_rich_text(body).is_empty(),
                        "{label}: deleted card must not render live body"
                    );
                    let clip = banner_clip(body).expect("deleted card must draw banner");
                    assert_eq!(clip.w, 204.0, "{label}: banner width");
                    assert_eq!(clip.h, 66.0, "{label}: banner height");
                    // Text area must keep a 12px gap before the 204px banner.
                    let note_clip = body
                        .prims
                        .iter()
                        .filter_map(|p| match p {
                            Prim::Text { clip: Some(r), .. } => Some(*r),
                            _ => None,
                        })
                        .next_back()
                        .expect("note clip");
                    assert_eq!(
                        clip.x - (note_clip.x + note_clip.w),
                        12.0,
                        "{label}: expected 12px gap between text and banner"
                    );
                }

                // Restore from trash without changing `doc_preview` or `env_rev`.
                toggle_dir.trashed.store(false, Ordering::Relaxed);
                let restored_body = layout_once(&mut flow, &host_snap, Some(&toggle_dir));
                assert_eq!(collect_rich_text(&restored_body), "Live synced paragraph");
                assert!(banner_clip(&restored_body).is_none());

                // 2. Nested A -> B -> C invalidation for DocPresence and doc_display icon changes.
                let nested_host = make_synced_host("doc:middle");
                let mut nested_flow = crate::block_flow::BlockFlow::new();
                let nested_live = layout_once(&mut nested_flow, &nested_host, Some(&toggle_dir));
                assert_eq!(collect_rich_text(&nested_live), "Live synced paragraph");

                toggle_dir.trashed.store(true, Ordering::Relaxed);
                toggle_dir.display_mode.store(0, Ordering::Relaxed);
                let nested_deleted_none =
                    layout_once(&mut nested_flow, &nested_host, Some(&toggle_dir));
                assert!(
                    collect_plain_texts(&nested_deleted_none)
                        .iter()
                        .any(|t| t == "This linked doc is deleted.")
                );
                let icon_svg = |body: &BlockBody| -> Option<String> {
                    body.prims.iter().find_map(|p| match p {
                        Prim::Icon { icon, .. } => Some(icon.svg_str().to_owned()),
                        _ => None,
                    })
                };
                toggle_dir.display_mode.store(2, Ordering::Relaxed);
                let nested_deleted_edgeless =
                    layout_once(&mut nested_flow, &nested_host, Some(&toggle_dir));
                let mut cold_nested = crate::block_flow::BlockFlow::new();
                let nested_deleted_edgeless_cold =
                    layout_once(&mut cold_nested, &nested_host, Some(&toggle_dir));
                assert_eq!(
                    icon_svg(&nested_deleted_edgeless),
                    icon_svg(&nested_deleted_edgeless_cold)
                );
                assert_ne!(
                    icon_svg(&nested_deleted_none),
                    icon_svg(&nested_deleted_edgeless),
                    "nested synced doc must invalidate icon when C's doc_display flips Page -> Edgeless"
                );
                toggle_dir.trashed.store(false, Ordering::Relaxed);
                let nested_restored =
                    layout_once(&mut nested_flow, &nested_host, Some(&toggle_dir));
                assert_eq!(collect_rich_text(&nested_restored), "Live synced paragraph");

                // 3. Hard-deleted unknown ID in a populated directory falls back to "Deleted page".
                let mut populated_dir = InMemoryDocDirectory::new();
                populated_dir.upsert(EditorDocSummary {
                    id: EditorDocId::new("doc:other"),
                    title: "Other Live Doc".into(),
                    mode: EditorDocMode::Page,
                    updated_at_ms: 1_000,
                });
                let missing_host = make_synced_host("doc:hard-deleted");
                let mut hard_flow = crate::block_flow::BlockFlow::new();
                let hard_body = layout_once(&mut hard_flow, &missing_host, Some(&populated_dir));
                assert_eq!(hard_body.height, 80.0);
                let hard_texts = collect_plain_texts(&hard_body);
                assert!(
                    hard_texts.iter().any(|t| t == "Deleted page"),
                    "hard-deleted doc must fall back to Deleted page, got {hard_texts:?}"
                );
                assert!(
                    hard_texts
                        .iter()
                        .any(|t| t == "This linked doc is deleted."),
                    "hard-deleted doc must show deleted notice, got {hard_texts:?}"
                );
                assert!(!hard_texts.iter().any(|t| t.starts_with("Updated")));
                assert_eq!(
                    banner_clip(&hard_body).map(|r| (r.w, r.h)),
                    Some((204.0, 66.0))
                );

                // 4. InMemoryDocDirectory with only snapshot+preview (no upsert) stays Live.
                let mut snap_only_dir = InMemoryDocDirectory::new();
                snap_only_dir.upsert_preview(
                    EditorDocId::new("doc:spec"),
                    EditorDocPreview {
                        title: "Snapshot Only".into(),
                        snippet: String::new(),
                        updated_at_ms: 1_000,
                        revision: 1,
                    },
                );
                snap_only_dir.upsert_snapshot(
                    EditorDocId::new("doc:spec"),
                    Arc::new(make_target_snapshot("doc:spec", "Snapshot only body")),
                );
                assert_eq!(
                    snap_only_dir.doc_presence(&EditorDocId::new("doc:spec")),
                    DocPresence::Live
                );
                let mut snap_only_flow = crate::block_flow::BlockFlow::new();
                let snap_only_body =
                    layout_once(&mut snap_only_flow, &host_snap, Some(&snap_only_dir));
                assert_eq!(collect_rich_text(&snap_only_body), "Snapshot only body");

                // 5. Empty `InMemoryDocDirectory` fixture stays Unknown and not deleted.
                let empty_dir = InMemoryDocDirectory::new();
                assert_eq!(
                    empty_dir.doc_presence(&EditorDocId::new("doc:hard-deleted")),
                    DocPresence::Unknown
                );
                let mut empty_flow = crate::block_flow::BlockFlow::new();
                let empty_body = layout_once(&mut empty_flow, &missing_host, Some(&empty_dir));
                let empty_texts = collect_plain_texts(&empty_body);
                assert!(
                    !empty_texts
                        .iter()
                        .any(|t| t == "This linked doc is deleted."),
                    "empty fixture must not misclassify as deleted: {empty_texts:?}"
                );
                assert!(banner_clip(&empty_body).is_none());

                // 6. Narrow widths (20px, 291px) clamp every primitive inside [0, width] in LTR & RTL.
                for direction in [ui::Direction::Ltr, ui::Direction::Rtl] {
                    for width in [20.0_f32, 291.0_f32] {
                        let mut narrow_flow = crate::block_flow::BlockFlow::new();
                        let body = layout_with(
                            &mut narrow_flow,
                            &missing_host,
                            Some(&populated_dir),
                            width,
                            direction,
                        );
                        assert_eq!(body.height, 80.0);
                        for prim in &body.prims {
                            match prim {
                                Prim::Icon { rect, .. } => {
                                    assert!(rect.x >= 0.0 && rect.x + rect.w <= width + 1e-3,
                                        "{direction:?} w={width}: icon out of bounds {rect:?}");
                                }
                                Prim::Text { x, clip, .. } => {
                                    assert!(*x >= 0.0 && *x <= width + 1e-3,
                                        "{direction:?} w={width}: text x={x} out of bounds");
                                    if let Some(c) = clip {
                                        assert!(c.x >= 0.0 && c.x + c.w <= width + 1e-3,
                                            "{direction:?} w={width}: text clip out of bounds {c:?}");
                                    }
                                }
                                Prim::Image { clip: Some(c), .. } => {
                                    assert!(c.x >= 0.0 && c.x + c.w <= width + 1e-3,
                                        "{direction:?} w={width}: banner clip out of bounds {c:?}");
                                }
                                _ => {}
                            }
                        }
                    }
                }

                // 7. `retain_and_upsert_docs` removes stale snapshot/preview/display for hard-deleted docs
                //    while keeping standalone unregistered snapshots intact.
                let mut sync_dir = InMemoryDocDirectory::new();
                let doc_a = EditorDocId::new("doc:a");
                let doc_b = EditorDocId::new("doc:b");
                let standalone_id = EditorDocId::new("doc:standalone");
                sync_dir.upsert(EditorDocSummary {
                    id: doc_a.clone(),
                    title: "Doc A".into(),
                    mode: EditorDocMode::Page,
                    updated_at_ms: 1_000,
                });
                sync_dir.upsert(EditorDocSummary {
                    id: doc_b.clone(),
                    title: "Doc B".into(),
                    mode: EditorDocMode::Page,
                    updated_at_ms: 1_000,
                });
                sync_dir.upsert_preview(
                    doc_b.clone(),
                    EditorDocPreview {
                        title: "Doc B".into(),
                        snippet: "Old B summary".into(),
                        updated_at_ms: 1_000,
                        revision: 1,
                    },
                );
                sync_dir.set_doc_display(
                    doc_b.clone(),
                    EditorDocDisplay {
                        mode: EditorDocMode::Page,
                        journal: None,
                    },
                );
                sync_dir.upsert_snapshot(
                    doc_b.clone(),
                    Arc::new(make_target_snapshot("doc:b", "Old B body")),
                );
                sync_dir.upsert_snapshot(
                    standalone_id.clone(),
                    Arc::new(make_target_snapshot("doc:standalone", "Standalone body")),
                );
                let host_b = make_synced_host("doc:b");
                let mut hot_sync = crate::block_flow::BlockFlow::new();
                let live_b = layout_once(&mut hot_sync, &host_b, Some(&sync_dir));
                assert_eq!(collect_rich_text(&live_b), "Old B body");
                assert!(!live_b.deleted_embed_card);

                // Hard-delete B by syncing only A.
                sync_dir.retain_and_upsert_docs([EditorDocSummary {
                    id: doc_a.clone(),
                    title: "Doc A".into(),
                    mode: EditorDocMode::Page,
                    updated_at_ms: 1_000,
                }]);
                assert_eq!(sync_dir.doc_presence(&doc_b), DocPresence::Deleted);
                assert!(sync_dir.doc_snapshot(&doc_b).is_none());
                assert!(
                    sync_dir.doc_snapshot(&standalone_id).is_some(),
                    "standalone snapshot never registered in docs must survive retain_and_upsert_docs"
                );
                let hot_del_b = layout_once(&mut hot_sync, &host_b, Some(&sync_dir));
                let mut cold_sync = crate::block_flow::BlockFlow::new();
                let cold_del_b = layout_once(&mut cold_sync, &host_b, Some(&sync_dir));
                for (label, body) in [("hot", &hot_del_b), ("cold", &cold_del_b)] {
                    assert!(
                        body.deleted_embed_card,
                        "{label}: expected deleted_embed_card"
                    );
                    assert_eq!(body.height, 80.0, "{label}: expected 80px deleted card");
                    assert!(
                        collect_rich_text(body).is_empty(),
                        "{label}: must not render old body"
                    );
                    let texts = collect_plain_texts(body);
                    assert!(
                        texts.iter().any(|t| t == "Doc B")
                            && texts.iter().any(|t| t == "This linked doc is deleted."),
                        "{label}: removed doc with cached preview must show deleted card: {texts:?}"
                    );
                }

                // Re-register B with new body and confirm hot & cold both recover.
                sync_dir.retain_and_upsert_docs([
                    EditorDocSummary {
                        id: doc_a,
                        title: "Doc A".into(),
                        mode: EditorDocMode::Page,
                        updated_at_ms: 1_000,
                    },
                    EditorDocSummary {
                        id: doc_b.clone(),
                        title: "Doc B Restored".into(),
                        mode: EditorDocMode::Page,
                        updated_at_ms: 2_000,
                    },
                ]);
                sync_dir.upsert_snapshot(
                    doc_b,
                    Arc::new(make_target_snapshot("doc:b", "Restored B body")),
                );
                let hot_restored_b = layout_once(&mut hot_sync, &host_b, Some(&sync_dir));
                let mut cold_sync_after = crate::block_flow::BlockFlow::new();
                let cold_restored_b = layout_once(&mut cold_sync_after, &host_b, Some(&sync_dir));
                assert_eq!(collect_rich_text(&hot_restored_b), "Restored B body");
                assert_eq!(collect_rich_text(&cold_restored_b), "Restored B body");
                assert!(!hot_restored_b.deleted_embed_card);
            });
        });
    }
}
