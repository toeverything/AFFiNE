//! Layout and paint builders for read-only embedded and reference blocks:
//! `affine:embed-linked-doc`, `affine:embed-synced-doc`, and `affine:surface-ref`, plus the
//! external embed cards in `external`.
//!
//! Strictly zero internal IDs (`doc:...`, `affine:frame`, `frame-...`) on card surfaces and
//! strictly zero CRDT writeback.

mod external;
mod vertical;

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
        let pad = 12.0;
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
        let resolved_title = match &preview {
            Some(p) => Some(p.title.as_str()).filter(|s| !s.trim().is_empty()),
            None => self
                .input
                .page_titles
                .get(page_id)
                .map(String::as_str)
                .filter(|s| !s.trim().is_empty()),
        }
        .unwrap_or(Key::EditorCommonUntitled.t(self.input.locale));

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
}
