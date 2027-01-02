use std::{
    collections::{BTreeMap, BTreeSet},
    hash::{BuildHasher, Hash, Hasher},
    rc::Rc,
    sync::OnceLock,
};

use blocksuite_playground_doc::{
    read::{self as doc, BlockContent, BlockNode, TextAlign as BlockAlign},
    schema::{ListType, ParagraphType, UnknownBlock},
};
use y_octo::{Any, TextDeltaOp, TextInsert};

use crate::database::{DatabaseAuthoringState, DatabaseUiState};

use super::{BlockBody, CaptionDraft, CodePreviewKind, EmbedCardState, EquationDraft, FlowPass};

fn fingerprint_hash_state() -> &'static ahash::RandomState {
    static STATE: OnceLock<ahash::RandomState> = OnceLock::new();
    STATE.get_or_init(|| {
        let mut bytes = [0u8; 32];
        if getrandom::fill(&mut bytes).is_ok() {
            let mut k = [0u64; 4];
            for (dst, chunk) in k.iter_mut().zip(bytes.chunks_exact(8)) {
                *dst = u64::from_ne_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
                ]);
            }
            ahash::RandomState::with_seeds(k[0], k[1], k[2], k[3])
        } else {
            let fallback = std::collections::hash_map::RandomState::new();
            ahash::RandomState::with_seeds(
                fallback.hash_one(0u64),
                fallback.hash_one(1u64),
                fallback.hash_one(2u64),
                fallback.hash_one(3u64),
            )
        }
    })
}

#[inline(always)]
fn new_fingerprint_hasher() -> ahash::AHasher {
    fingerprint_hash_state().build_hasher()
}

#[inline]
fn is_plain_unformatted_rich_text(text: &doc::RichText) -> bool {
    match text.delta.as_slice() {
        [] => true,
        [
            TextDeltaOp::Insert {
                insert: TextInsert::Text(_),
                format: None,
            },
        ] => true,
        _ => false,
    }
}

impl FlowPass<'_> {
    /// Compute the pass-wide environment fingerprint once per layout pass.
    pub(super) fn env_fingerprint_hash(&self) -> u64 {
        let mut h = new_fingerprint_hasher();
        (
            self.input.width.to_bits(),
            self.input.theme,
            self.input.env_rev,
            self.input
                .typography
                .as_ref()
                .map(|t| (t.family(), t.size_px().to_bits(), t.scale().to_bits())),
            self.direction.is_rtl(),
            self.input.form_factor,
            self.input.default_code_line_numbers,
            self.text_color_override
                .map(|c| (c.h.to_bits(), c.s.to_bits(), c.l.to_bits(), c.a.to_bits())),
            &self.container_text_style.font_family,
            self.container_text_style.font_weight.map(f32::to_bits),
            self.container_text_style.italic,
            self.container_text_style.default_align,
        )
            .hash(&mut h);
        (
            self.window.text_system().font_cache_key(),
            self.window.scale_factor().to_bits(),
            f32::from(self.window.viewport_size().width) <= super::NARROW_VIEWPORT,
        )
            .hash(&mut h);
        h.finish()
    }

    pub(super) fn finish_fingerprint<T: Hash + ?Sized>(&self, content: &T) -> u64 {
        let mut h = new_fingerprint_hasher();
        self.env_fingerprint_hash().hash(&mut h);
        content.hash(&mut h);
        h.finish()
    }

    pub(super) fn body<T: Hash + ?Sized>(
        &mut self,
        key: &str,
        content: &T,
        build: impl FnOnce(&mut Self) -> BlockBody,
    ) -> Rc<BlockBody> {
        if let Some(body) = self.reuse_clean_body(key) {
            return body;
        }
        let fingerprint = self.finish_fingerprint(content);
        self.body_with_hash(key, fingerprint, build)
    }

    pub(super) fn node_fingerprint_hash_with_env(
        &self,
        node: &BlockNode,
        width: f32,
        list_depth: usize,
        align: BlockAlign,
        env_fp: u64,
    ) -> (u64, bool) {
        if self.input.equation_draft.is_none()
            && self.image_resize_preview.is_none()
            && self.caption_draft.is_none()
            && matches!(
                &node.content,
                BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. }
                    if is_plain_unformatted_rich_text(text)
            )
        {
            let mut h = new_fingerprint_hasher();
            env_fp.hash(&mut h);
            node.content.shash(&mut h);
            self.preedit_text(node).shash(&mut h);
            (node.children.is_empty(), width.to_bits(), list_depth, align).hash(&mut h);
            (
                None::<&EquationDraft>,
                0u64,
                None::<crate::directory::EditorDocPreview>,
                None::<(
                    crate::directory::DocPresence,
                    Option<crate::directory::EditorDocDisplay>,
                )>,
                self.input.utc_offset_minutes,
                0u64,
            )
                .hash(&mut h);
            0u8.hash(&mut h);
            (
                None::<u64>,
                false,
                None::<EmbedCardState>,
                self.folded(node),
                None::<(u32, u32)>,
                0u8,
                None::<[Option<&str>; 2]>,
                None::<[Option<&str>; 2]>,
                None::<u64>,
                None::<u64>,
                None::<&CaptionDraft>,
            )
                .hash(&mut h);
            return (h.finish(), false);
        }
        self.node_fingerprint_hash_with_env_general(node, width, list_depth, align, env_fp)
    }

    fn node_fingerprint_hash_with_env_general(
        &self,
        node: &BlockNode,
        width: f32,
        list_depth: usize,
        align: BlockAlign,
        env_fp: u64,
    ) -> (u64, bool) {
        let mut h = new_fingerprint_hasher();
        env_fp.hash(&mut h);
        node.content.shash(&mut h);
        self.preedit_text(node).shash(&mut h);
        (node.children.is_empty(), width.to_bits(), list_depth, align).hash(&mut h);

        let draft = self.input.equation_draft.filter(|d| match d {
            EquationDraft::Block { block_id, .. } | EquationDraft::Inline { block_id, .. } => {
                block_id == &node.id
            }
        });
        let preview_rev =
            super::preview::node_preview_fingerprint(node, draft, self.input.pdf_previews);
        let (embed_preview, embed_doc_state) = match &node.content {
            BlockContent::EmbedLinkedDoc { page_id, .. }
            | BlockContent::EmbedSyncedDoc { page_id, .. } => {
                let doc_id = crate::directory::EditorDocId::from(page_id.as_str());
                self.input.doc_directory.map_or((None, None), |dir| {
                    (
                        dir.doc_preview(&doc_id),
                        Some(super::embed_blocks::synced_doc_state_signature(
                            dir, &doc_id,
                        )),
                    )
                })
            }
            _ => (None, None),
        };
        let block_utc_offset = embed_preview
            .as_ref()
            .filter(|p| p.updated_at_ms > 0)
            .map_or(self.input.utc_offset_minutes, |p| {
                self.input.utc_offset_for(p.updated_at_ms)
            });
        let surface_ref_sig = match &node.content {
            BlockContent::SurfaceRef { reference, .. } => {
                self.surface_ref_fingerprint_cached(reference, &node.id)
            }
            _ => 0,
        };
        (
            draft,
            preview_rev,
            embed_preview,
            embed_doc_state,
            block_utc_offset,
            surface_ref_sig,
        )
            .hash(&mut h);

        if matches!(node.content, BlockContent::Database(_)) {
            let off = i64::from(self.input.utc_offset_for(self.database_state.clock_ms));
            let day = self
                .database_state
                .clock_ms
                .saturating_add(off * 60_000)
                .div_euclid(86_400_000);
            (
                1u8,
                self.database_state.mobile_readonly,
                self.database_state.write_readonly,
                day,
            )
                .hash(&mut h);
            for row in &node.children {
                let icon = crate::database::row_type_icon(row);
                if icon.name != ui_tokens::icons::TEXT.name {
                    (&row.id, icon.name).hash(&mut h);
                }
            }
            self.database_state
                .ui_state(&node.id)
                .filter(|s| **s != DatabaseUiState::default())
                .shash(&mut h);
        } else {
            0u8.hash(&mut h);
        }

        let code_preview_sig = match &node.content {
            BlockContent::Code { language, text, .. }
                if self.code_preview_blocks.contains(&node.id) =>
            {
                let text = self
                    .preedit_text(node)
                    .map_or(text.as_str(), |preedit| preedit.plain.as_str());
                Some(
                    CodePreviewKind::from_language(language)
                        .map_or_else(super::preview_revision, |k| {
                            super::code_preview::code_preview_revision(k, text)
                        }),
                )
            }
            _ => None,
        };
        let table_focused = matches!(node.content, BlockContent::Table(_))
            && self.focused_table_block == Some(node.id.as_str());
        let embed_card_state = matches!(node.content, BlockContent::ExternalEmbed { .. })
            .then(|| self.effective_embed_state(&node.id));
        let image_preview_sig = self
            .image_resize_preview
            .filter(|(id, _, _)| *id == node.id)
            .map(|(_, w, h)| (w.to_bits(), h.to_bits()));
        let extra_prop_sig: u8 = match &node.content {
            BlockContent::Bookmark { .. } => {
                match node.props.get("prop:style").and_then(|v| v.as_str()) {
                    Some("list") => 1,
                    Some("vertical") => 2,
                    Some("cube") => 3,
                    _ => 0,
                }
            }
            BlockContent::Attachment {
                name,
                mime_type,
                source_id,
                embed,
                ..
            } => {
                let style_bits = match node.props.get("prop:style").and_then(|v| v.as_str()) {
                    Some("horizontal" | "horizontalThin") => 1,
                    Some("cube" | "cubeThick") => 2,
                    _ => 0,
                };
                let audio_host = *embed
                    && !source_id.is_empty()
                    && super::has_audio_playback_host()
                    && doc::is_audio_attachment(name, mime_type);
                style_bits
                    | (u8::from(audio_host) << 2)
                    | (u8::from(self.has_canvas_frame(node)) << 3)
            }
            BlockContent::EmbedLinkedDoc { .. } => u8::from(self.has_canvas_frame(node)),
            BlockContent::Code { .. } => {
                let ln = match node.props.get("prop:lineNumber").and_then(|v| v.as_bool()) {
                    None => 0,
                    Some(false) => 1,
                    Some(true) => 2,
                };
                ln | (u8::from(
                    node.props
                        .get("prop:collapsed")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                ) << 2)
            }
            BlockContent::Callout { .. } => match node.children.first().map(|c| &c.content) {
                Some(BlockContent::Paragraph { kind, .. }) => (*kind as u8).wrapping_add(1),
                _ => 0,
            },
            _ => 0,
        };
        let linked_doc_alias =
            matches!(&node.content, BlockContent::EmbedLinkedDoc { .. }).then(|| {
                ["prop:title", "prop:description"]
                    .map(|k| node.props.get(k).and_then(|v| v.as_str()))
            });
        let callout_icon_style = match &node.content {
            BlockContent::Callout { .. } => node
                .props
                .get("prop:icon")
                .map(|icon| ["type", "color"].map(|k| icon.get(k).and_then(|v| v.as_str()))),
            _ => None,
        };
        let doc_id = &self.input.snapshot.doc_id;
        let (doc_display_sig, has_mentions) =
            self.input.doc_directory.map_or((None, false), |dir| {
                super::display_sig::block_doc_display_signature_with_mentions(
                    node,
                    self.input.snapshot,
                    dir,
                    doc_id,
                    self.embed_depth,
                    &self.visited_embeds,
                )
            });
        let preview_resources = super::display_sig::block_preview_resource_signature(
            node,
            self.input,
            self.embed_depth,
            &self.visited_embeds,
        );
        (
            code_preview_sig,
            table_focused,
            embed_card_state,
            self.folded(node),
            image_preview_sig,
            extra_prop_sig,
            linked_doc_alias,
            callout_icon_style,
            doc_display_sig,
            preview_resources,
            self.caption_draft.filter(|d| d.block_id == node.id),
        )
            .hash(&mut h);
        (h.finish(), has_mentions)
    }
}

trait StructuralHash {
    fn shash(&self, h: &mut impl Hasher);
}

macro_rules! impl_shash_leaf {
    (std: $($ty:ty),* $(,)?) => { $(impl StructuralHash for $ty { fn shash(&self, h: &mut impl Hasher) { self.hash(h); } })* };
    (unit: $($ty:ty),* $(,)?) => { $(impl StructuralHash for $ty { fn shash(&self, h: &mut impl Hasher) { (*self as u8).hash(h); } })* };
    (bits: $($ty:ty),* $(,)?) => { $(impl StructuralHash for $ty { fn shash(&self, h: &mut impl Hasher) { self.to_bits().hash(h); } })* };
}

macro_rules! impl_shash_struct {
    ($($ty:ty { $($field:ident),* $(,)? });* $(;)?) => {
        $(impl StructuralHash for $ty {
            fn shash(&self, h: &mut impl Hasher) {
                let Self { $($field),* } = self;
                $($field.shash(h);)*
            }
        })*
    };
}

macro_rules! impl_shash_enum {
    ($($ty:ty { $($idx:literal => $var:ident $({ $($f:ident),* })? $(( $($t:ident),* ))?),* $(,)? });* $(;)?) => {
        $(impl StructuralHash for $ty {
            fn shash(&self, h: &mut impl Hasher) {
                match self {
                    $(Self::$var $({ $($f),* })? $(( $($t),* ))? => {
                        ($idx as u8).hash(h);
                        $($($f.shash(h);)*)?
                        $($($t.shash(h);)*)?
                    })*
                }
            }
        })*
    };
}

impl_shash_leaf!(bits: f32, f64);
impl_shash_leaf!(std: bool, u32, usize, i32, i64, String, (i32, u32), (String, String), BTreeSet<String>, BTreeSet<(String, String)>, BlockAlign, doc::ExternalEmbedKind, doc::DatabaseViewMode, doc::TranscriptionData);
impl_shash_leaf!(unit: ParagraphType, ListType, doc::NoteDisplayMode, doc::ShapeType, doc::StrokeStyle, doc::ShapeStyle, doc::VerticalAlign, doc::EndpointStyle, doc::ConnectorMode, doc::MindmapLayoutType, doc::MindmapStyle);

impl<T: StructuralHash + ?Sized> StructuralHash for &T {
    fn shash(&self, h: &mut impl Hasher) {
        (**self).shash(h);
    }
}

impl<T: StructuralHash> StructuralHash for Option<T> {
    fn shash(&self, h: &mut impl Hasher) {
        match self {
            None => 0u8.hash(h),
            Some(v) => {
                1u8.hash(h);
                v.shash(h);
            }
        }
    }
}

impl<T: StructuralHash> StructuralHash for Vec<T> {
    fn shash(&self, h: &mut impl Hasher) {
        self.len().hash(h);
        for v in self {
            v.shash(h);
        }
    }
}

impl<T: StructuralHash, const N: usize> StructuralHash for [T; N] {
    fn shash(&self, h: &mut impl Hasher) {
        for v in self {
            v.shash(h);
        }
    }
}

impl<K: Hash, V: StructuralHash> StructuralHash for BTreeMap<K, V> {
    fn shash(&self, h: &mut impl Hasher) {
        self.len().hash(h);
        for (k, v) in self {
            k.hash(h);
            v.shash(h);
        }
    }
}

impl StructuralHash for crate::database::CellRange {
    fn shash(&self, h: &mut impl Hasher) {
        super::surface_ref::hash_debug(self, h);
    }
}

impl StructuralHash for DatabaseAuthoringState {
    fn shash(&self, h: &mut impl Hasher) {
        if *self == Self::default() {
            0u8.hash(h);
        } else {
            1u8.hash(h);
            super::surface_ref::hash_debug(self, h);
        }
    }
}

impl StructuralHash for serde_json::Value {
    fn shash(&self, h: &mut impl Hasher) {
        match self {
            Self::Null => 0u8.hash(h),
            Self::Bool(b) => (1u8, b).hash(h),
            Self::Number(n) => {
                2u8.hash(h);
                if let Some(i) = n.as_i64() {
                    (0u8, i).hash(h);
                } else if let Some(u) = n.as_u64() {
                    (1u8, u).hash(h);
                } else if let Some(f) = n.as_f64() {
                    (2u8, f.to_bits()).hash(h);
                } else {
                    3u8.hash(h);
                }
            }
            Self::String(s) => (3u8, s).hash(h),
            Self::Array(items) => {
                4u8.hash(h);
                items.shash(h);
            }
            Self::Object(map) => {
                (5u8, map.len()).hash(h);
                for (k, val) in map {
                    k.hash(h);
                    val.shash(h);
                }
            }
        }
    }
}

impl StructuralHash for Any {
    fn shash(&self, h: &mut impl Hasher) {
        match self {
            Self::Undefined => 0u8.hash(h),
            Self::Null => 1u8.hash(h),
            Self::Integer(v) => (2u8, v).hash(h),
            Self::Float32(v) => (3u8, v.0.to_bits()).hash(h),
            Self::Float64(v) => (4u8, v.0.to_bits()).hash(h),
            Self::BigInt64(v) => (5u8, v).hash(h),
            Self::False => 6u8.hash(h),
            Self::True => 7u8.hash(h),
            Self::String(s) => (8u8, s).hash(h),
            Self::Object(map) => {
                (9u8, map.len()).hash(h);
                // Combine entry hashes commutatively so HashMap order never changes the digest.
                let (mut xor_acc, mut sum_acc) = (0u64, 0u64);
                for (k, v) in map.iter() {
                    let mut entry = new_fingerprint_hasher();
                    k.hash(&mut entry);
                    v.shash(&mut entry);
                    let eh = entry.finish();
                    xor_acc ^= eh;
                    sum_acc = sum_acc.wrapping_add(eh);
                }
                (xor_acc, sum_acc).hash(h);
            }
            Self::Array(items) => {
                10u8.hash(h);
                items.shash(h);
            }
            Self::Binary(bytes) => (11u8, bytes).hash(h),
        }
    }
}

impl StructuralHash for TextDeltaOp {
    fn shash(&self, h: &mut impl Hasher) {
        match self {
            Self::Insert { insert, format } => {
                0u8.hash(h);
                match insert {
                    TextInsert::Text(s) => (0u8, s).hash(h),
                    TextInsert::Embed(items) => {
                        1u8.hash(h);
                        items.shash(h);
                    }
                }
                format.shash(h);
            }
            Self::Retain { retain, format } => {
                (1u8, retain).hash(h);
                format.shash(h);
            }
            Self::Delete { delete } => (2u8, delete).hash(h),
        }
    }
}

impl StructuralHash for doc::RichText {
    fn shash(&self, h: &mut impl Hasher) {
        match self.delta.as_slice() {
            [] => {
                0u8.hash(h);
                self.plain.hash(h);
            }
            [
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(s),
                    format: None,
                },
            ] if s == &self.plain => {
                1u8.hash(h);
                self.plain.hash(h);
            }
            _ => {
                2u8.hash(h);
                self.plain.hash(h);
                self.delta.shash(h);
            }
        }
    }
}

impl_shash_struct! {
    doc::TableRow { row_id, order, background_color };
    doc::TableColumn { column_id, order, width, background_color };
    doc::TableCell { text };
    doc::TableData { rows, columns, cells };
    doc::DatabaseColumn { id, column_type, name, data };
    doc::DatabaseRow { row_id, title, created_at };
    doc::DatabaseViewColumn { id, width, hide, stat_calc_type };
    doc::DatabaseGroupBy { kind, column_id, name, sort, hide_empty };
    doc::DatabaseGroupProperty { key, hide, manually_card_sort };
    doc::DatabaseViewHeader { title_column, icon_column, image_column, cover_column };
    doc::DatabaseCalendarDate { start_column_id, end_column_id };
    doc::DatabaseCalendarCard { title_column_id, visible_property_ids };
    doc::DatabaseView {
        id, name, mode, columns, filter, sort, group_by, group_properties, header, date, card, ui,
        extra,
    };
    doc::DatabaseData { title, columns, rows, cells, views };
    DatabaseUiState {
        active_view_id, calendar_month, calendar_selected_day, calendar_empty_hint_dismissed_views,
        view_tabs_scroll_px,
        reveal_active_tab, more_views_open, more_views_scroll_y, mobile_readonly_notice, collapsed_groups,
        selected_rows, selected_kanban_cards, focused_cell, focused_group, cell_range, search_query, authoring,
    };
    doc::ConnectorEndpoint { id, position };
    doc::ConnectorLabelOffset { distance, anchor };
    doc::ConnectorLabelConstraints { has_max_width, max_width };
    doc::ConnectorLabelStyle { color, font_family, font_size, font_weight, font_style, text_align };
    doc::SurfaceShape {
        shape_type, radius, xywh, filled, fill_color, stroke_color, stroke_width, stroke_style,
        shape_style, roughness, text, text_display, color, font_family, font_size, font_weight,
        font_style, text_align, text_vertical_align, padding,
    };
    doc::SurfaceConnector {
        rough, mode, source, target, stroke, stroke_width, stroke_style, roughness,
        front_endpoint_style, rear_endpoint_style, text, label_display, label_xywh, label_offset,
        label_constraints, label_style,
    };
    doc::SurfaceStroke { simulated_pressure, points, xywh, color, line_width };
    doc::SurfaceText {
        xywh, text, color, font_family, font_size, font_weight, font_style, text_align,
        has_max_width,
    };
    doc::MindmapNodeDetail { index, parent, collapsed };
    doc::SurfaceMindmap { layout_type, style, nodes };
    doc::SurfaceElement { id, index, hidden, locked_by_self, seed, rotate, props, kind };
    UnknownBlock { id, flavour, version, children, prop_keys };
}

impl_shash_enum! {
    doc::ColorValue {
        0 => Single(s),
        1 => Themed { light, dark },
    };
    doc::DatabaseCellValue {
        0 => RichText(rt),
        1 => Text(s),
        2 => MultiSelect(items),
        3 => Number(n),
        4 => Integer(i),
        5 => Bool(b),
        6 => Null,
        7 => Json(v),
    };
    doc::SurfaceElementKind {
        0 => Shape(s),
        1 => Connector(c),
        2 => Brush(s),
        3 => Highlighter(s),
        4 => Text(t),
        5 => Group { title, children },
        6 => Mindmap(m),
        7 => Unknown { element_type },
    };
    BlockContent {
        0 => Page { title },
        1 => Surface { element_count, elements },
        2 => Note { display_mode, xywh, background, hidden },
        3 => Paragraph { kind, text, collapsed, text_align },
        4 => List { kind, checked, collapsed, text, order, numbered_index, text_align },
        5 => Divider,
        6 => Code { language, wrap, text, caption },
        7 => Image { source_id, width, height, caption, text_align },
        8 => Bookmark { url, title, description, caption },
        9 => Frame { title, xywh },
        10 => EdgelessText { xywh },
        11 => Latex { latex },
        12 => Callout { icon, text, background_color },
        13 => Table(table),
        14 => Attachment { name, size, mime_type, source_id, caption, embed },
        15 => EmbedLinkedDoc { page_id, style, caption },
        16 => EmbedSyncedDoc { page_id, caption },
        17 => SurfaceRef { reference, ref_flavour, caption },
        18 => ExternalEmbed { kind, url, title, description, html, caption },
        19 => Database(db),
        20 => Unknown(u),
        21 => Transcription(t),
    };
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, HashMap};

    use blocksuite_playground_doc::{
        read::{
            BlockContent, BlockNode, ColorValue, DatabaseCellValue, DatabaseColumn, DatabaseData,
            DatabaseRow, DatabaseView, DatabaseViewColumn, DatabaseViewMode, ExternalEmbedKind,
            NoteDisplayMode, PageSnapshot, RichText, ShapeStyle, ShapeType, StrokeStyle,
            SurfaceElement, SurfaceElementKind, SurfaceShape, TableCell, TableColumn, TableData,
            TableRow, TextAlign, VerticalAlign,
        },
        schema::{ListType, ParagraphType, UnknownBlock},
    };
    use serde_json::json;
    use ui::{AppContext as _, Application, Direction, HeadlessPlatform, Hsla, WindowOptions};
    use y_octo::{AHashMap, Any, TextAttributes, TextDeltaOp, TextInsert};

    use super::*;
    use crate::block_flow::{
        BlockFlow, CaptionDraft, ContainerTextStyle, EditorFontStyle, EditorTypography,
        EmbedCardState, EquationDraft, FlowInput, FormFactor,
    };
    use crate::theme::{PlaygroundTheme, register_bundled_fonts};

    impl FlowPass<'_> {
        fn node_fingerprint_hash(
            &self,
            node: &BlockNode,
            width: f32,
            list_depth: usize,
            align: TextAlign,
        ) -> u64 {
            let env_fp = self.env_fingerprint_hash();
            self.node_fingerprint_hash_with_env(node, width, list_depth, align, env_fp)
                .0
        }
    }

    fn rich(s: &str, bold: bool) -> RichText {
        let format = bold.then(|| TextAttributes::from([("bold".into(), Any::True)]));
        RichText {
            plain: s.into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(s.into()),
                format,
            }],
        }
    }

    fn make_node(id: &str, flavour: &str, content: BlockContent) -> BlockNode {
        BlockNode {
            id: id.into(),
            flavour: flavour.into(),
            version: Some(1),
            content,
            props: BTreeMap::new(),
            children: Vec::new(),
        }
    }

    #[test]
    fn database_row_type_and_edits_replace_only_its_cached_body() {
        use crate::{block_flow::Prim, theme::IconPaint};

        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let paragraph = |kind| BlockContent::Paragraph {
                    kind,
                    text: RichText::default(),
                    collapsed: false,
                    text_align: None,
                };
                let row = || DatabaseRow {
                    row_id: "r1".into(),
                    ..Default::default()
                };
                let mut db = make_node(
                    "db",
                    "affine:database",
                    BlockContent::Database(DatabaseData {
                        rows: vec![row()],
                        ..Default::default()
                    }),
                );
                db.children.push(make_node(
                    "r1",
                    "affine:paragraph",
                    paragraph(ParagraphType::Text),
                ));
                let mut nodes = [
                    db,
                    make_node("p", "affine:paragraph", paragraph(ParagraphType::Text)),
                ];
                let snapshot = PageSnapshot {
                    doc_id: "doc:cache".into(),
                    root: None,
                    detached: Vec::new(),
                    surface_ref_registration: Default::default(),
                    lookup: Default::default(),
                };
                let input = FlowInput {
                    typography: None,
                    snapshot: &snapshot,
                    width: 600.0,
                    theme: PlaygroundTheme::Light,
                    page_titles: &BTreeMap::new(),
                    images: &HashMap::new(),
                    pdf_previews: None,
                    doc_directory: None,
                    equation_draft: None,
                    env_rev: 1,
                    direction: Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    default_code_line_numbers: None,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                };
                let has_icon = |layout: &crate::block_flow::FlowLayout, name| {
                    let icon = IconPaint::named(name);
                    let svg = icon.svg_str();
                    layout.block("db").unwrap().body.prims.iter().any(
                        |prim| matches!(prim, Prim::Icon { icon, .. } if icon.svg_str() == svg),
                    )
                };
                let mut flow = BlockFlow::new();
                let before = flow.layout_nodes(&nodes, &input, window);
                assert!(has_icon(&before, "TextIcon"));

                let original_db_content = nodes[0].content.clone();
                nodes[0].children[0].content = paragraph(ParagraphType::H1);
                assert_eq!(nodes[0].content, original_db_content);
                let after = flow.layout_nodes(&nodes, &input, window);
                assert!(has_icon(&after, "Heading1Icon"));
                assert_eq!((after.stats.laid_out, after.stats.reused), (1, 1));

                nodes[0].children[0].content = paragraph(ParagraphType::Text);
                let reverted = flow.layout_nodes(&nodes, &input, window);
                assert!(has_icon(&reverted, "TextIcon"));
                assert!(!has_icon(&reverted, "Heading1Icon"));
                assert_eq!((reverted.stats.laid_out, reverted.stats.reused), (1, 1));

                let BlockContent::Database(db) = &mut nodes[0].content else {
                    unreachable!()
                };
                db.cells.insert(
                    ("r1".into(), "status".into()),
                    DatabaseCellValue::Text("Done".into()),
                );
                let edited = flow.layout_nodes(&nodes, &input, window);
                assert_eq!((edited.stats.laid_out, edited.stats.reused), (1, 1));

                let BlockContent::Database(db) = &mut nodes[0].content else {
                    unreachable!()
                };
                db.rows.push(DatabaseRow {
                    row_id: "r2".into(),
                    ..Default::default()
                });
                nodes[0].children.push(make_node(
                    "r2",
                    "affine:paragraph",
                    paragraph(ParagraphType::Text),
                ));
                let added = flow.layout_nodes(&nodes, &input, window);
                assert_eq!((added.stats.laid_out, added.stats.reused), (1, 1));
                let BlockContent::Database(db) = &mut nodes[0].content else {
                    unreachable!()
                };
                db.rows.pop();
                nodes[0].children.pop();
                let removed = flow.layout_nodes(&nodes, &input, window);
                assert_eq!((removed.stats.laid_out, removed.stats.reused), (1, 1));
                let steady = flow.layout_nodes(&nodes, &input, window);
                assert_eq!((steady.stats.laid_out, steady.stats.reused), (0, 2));
            })
            .unwrap();
        });
    }

    fn hash_content_once(content: &BlockContent) -> u64 {
        let mut h = new_fingerprint_hasher();
        content.shash(&mut h);
        h.finish()
    }

    #[test]
    fn block_content_structural_hash_tracks_every_variant_and_key_field() {
        let base_table = TableData {
            rows: vec![TableRow {
                row_id: "r1".into(),
                order: "a0".into(),
                background_color: None,
            }],
            columns: vec![TableColumn {
                column_id: "c1".into(),
                order: "a0".into(),
                width: Some(120.0),
                background_color: None,
            }],
            cells: BTreeMap::from([(
                ("r1".into(), "c1".into()),
                TableCell {
                    text: rich("cell", false),
                },
            )]),
        };
        let mut alt_table_cell = base_table.clone();
        alt_table_cell.cells.insert(
            ("r1".into(), "c1".into()),
            TableCell {
                text: rich("cell", true),
            },
        );
        let mut alt_table_col_w = base_table.clone();
        alt_table_col_w.columns[0].width = Some(160.0);

        let base_db = DatabaseData {
            title: rich("DB", false),
            columns: vec![DatabaseColumn {
                id: "c1".into(),
                column_type: "number".into(),
                name: "Val".into(),
                data: json!({"format": "plain"}),
            }],
            rows: vec![DatabaseRow {
                row_id: "r1".into(),
                title: rich("Row 1", false),
                created_at: Some(100),
            }],
            cells: BTreeMap::from([(("r1".into(), "c1".into()), DatabaseCellValue::Number(1.5))]),
            views: vec![DatabaseView {
                id: "v1".into(),
                name: "Table".into(),
                mode: DatabaseViewMode::Table,
                columns: vec![DatabaseViewColumn {
                    id: "c1".into(),
                    width: Some(150.0),
                    hide: Some(false),
                    stat_calc_type: None,
                }],
                filter: None,
                sort: None,
                group_by: None,
                group_properties: Vec::new(),
                header: None,
                date: None,
                card: None,
                ui: None,
                extra: BTreeMap::new(),
            }],
        };
        let mut alt_db_cell = base_db.clone();
        alt_db_cell
            .cells
            .insert(("r1".into(), "c1".into()), DatabaseCellValue::Number(2.5));
        let mut alt_db_view = base_db.clone();
        alt_db_view.views[0].mode = DatabaseViewMode::Kanban;

        let base_shape = SurfaceElement {
            id: "s1".into(),
            index: "a0".into(),
            hidden: false,
            locked_by_self: false,
            seed: 7,
            rotate: 0.0,
            props: BTreeMap::new(),
            kind: SurfaceElementKind::Shape(SurfaceShape {
                shape_type: ShapeType::Rect,
                radius: 0.0,
                xywh: [0.0, 0.0, 100.0, 60.0],
                filled: true,
                fill_color: ColorValue::Single("#fff".into()),
                stroke_color: ColorValue::Single("#000".into()),
                stroke_width: 2.0,
                stroke_style: StrokeStyle::Solid,
                shape_style: ShapeStyle::General,
                roughness: 1.4,
                text: rich("Box", false),
                text_display: true,
                color: ColorValue::Single("#111".into()),
                font_family: "Inter".into(),
                font_size: 16.0,
                font_weight: "400".into(),
                font_style: "normal".into(),
                text_align: TextAlign::Center,
                text_vertical_align: VerticalAlign::Center,
                padding: [10.0, 20.0],
            }),
        };
        let mut alt_shape = base_shape.clone();
        alt_shape.rotate = 15.0;

        let pairs: Vec<(&str, BlockContent, BlockContent)> = vec![
            (
                "paragraph_text",
                BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: rich("hello", false),
                    collapsed: false,
                    text_align: None,
                },
                BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: rich("world", false),
                    collapsed: false,
                    text_align: None,
                },
            ),
            (
                "paragraph_marks",
                BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: rich("hello", false),
                    collapsed: false,
                    text_align: None,
                },
                BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: rich("hello", true),
                    collapsed: false,
                    text_align: None,
                },
            ),
            (
                "paragraph_heading_level",
                BlockContent::Paragraph {
                    kind: ParagraphType::H1,
                    text: rich("title", false),
                    collapsed: false,
                    text_align: None,
                },
                BlockContent::Paragraph {
                    kind: ParagraphType::H2,
                    text: rich("title", false),
                    collapsed: false,
                    text_align: None,
                },
            ),
            (
                "list_checked",
                BlockContent::List {
                    kind: ListType::Todo,
                    checked: false,
                    collapsed: false,
                    text: rich("task", false),
                    order: None,
                    numbered_index: None,
                    text_align: None,
                },
                BlockContent::List {
                    kind: ListType::Todo,
                    checked: true,
                    collapsed: false,
                    text: rich("task", false),
                    order: None,
                    numbered_index: None,
                    text_align: None,
                },
            ),
            (
                "code_language",
                BlockContent::Code {
                    language: "rust".into(),
                    wrap: false,
                    text: "let x = 1;".into(),
                    caption: String::new(),
                },
                BlockContent::Code {
                    language: "python".into(),
                    wrap: false,
                    text: "let x = 1;".into(),
                    caption: String::new(),
                },
            ),
            (
                "image_dimensions",
                BlockContent::Image {
                    source_id: "blob-1".into(),
                    width: Some(320.0),
                    height: Some(200.0),
                    caption: String::new(),
                    text_align: None,
                },
                BlockContent::Image {
                    source_id: "blob-1".into(),
                    width: Some(360.0),
                    height: Some(200.0),
                    caption: String::new(),
                    text_align: None,
                },
            ),
            (
                "callout_bg",
                BlockContent::Callout {
                    icon: "Info".into(),
                    text: rich("note", false),
                    background_color: Some("blue".into()),
                },
                BlockContent::Callout {
                    icon: "Info".into(),
                    text: rich("note", false),
                    background_color: Some("green".into()),
                },
            ),
            (
                "table_cell_marks",
                BlockContent::Table(base_table.clone()),
                BlockContent::Table(alt_table_cell),
            ),
            (
                "table_col_width",
                BlockContent::Table(base_table),
                BlockContent::Table(alt_table_col_w),
            ),
            (
                "database_cell_value",
                BlockContent::Database(base_db.clone()),
                BlockContent::Database(alt_db_cell),
            ),
            (
                "database_view_mode",
                BlockContent::Database(base_db),
                BlockContent::Database(alt_db_view),
            ),
            (
                "surface_element_rotate",
                BlockContent::Surface {
                    element_count: 1,
                    elements: vec![base_shape],
                },
                BlockContent::Surface {
                    element_count: 1,
                    elements: vec![alt_shape],
                },
            ),
            (
                "external_embed_kind",
                BlockContent::ExternalEmbed {
                    kind: ExternalEmbedKind::Youtube,
                    url: "https://example.com".into(),
                    title: None,
                    description: None,
                    html: None,
                    caption: String::new(),
                },
                BlockContent::ExternalEmbed {
                    kind: ExternalEmbedKind::Figma,
                    url: "https://example.com".into(),
                    title: None,
                    description: None,
                    html: None,
                    caption: String::new(),
                },
            ),
            (
                "unknown_flavour",
                BlockContent::Unknown(UnknownBlock {
                    id: "u1".into(),
                    flavour: "custom:a".into(),
                    version: Some(1),
                    children: Vec::new(),
                    prop_keys: vec!["prop:x".into()],
                }),
                BlockContent::Unknown(UnknownBlock {
                    id: "u1".into(),
                    flavour: "custom:b".into(),
                    version: Some(1),
                    children: Vec::new(),
                    prop_keys: vec!["prop:x".into()],
                }),
            ),
        ];

        for (label, left, right) in pairs {
            assert_eq!(
                hash_content_once(&left),
                hash_content_once(&left),
                "hash must be deterministic for {label}"
            );
            assert_ne!(
                hash_content_once(&left),
                hash_content_once(&right),
                "hash must change for {label}"
            );
        }
    }

    #[test]
    fn any_object_hash_is_order_independent_and_value_sensitive() {
        let mut map_a = AHashMap::default();
        map_a.insert("type".to_string(), Any::String("LinkedPage".into()));
        map_a.insert("pageId".to_string(), Any::String("doc-1".into()));
        map_a.insert("flag".to_string(), Any::True);

        let mut map_b = AHashMap::default();
        map_b.insert("flag".to_string(), Any::True);
        map_b.insert("pageId".to_string(), Any::String("doc-1".into()));
        map_b.insert("type".to_string(), Any::String("LinkedPage".into()));

        let mut map_c = map_b.clone();
        map_c.insert("pageId".to_string(), Any::String("doc-2".into()));

        let hash_one = |m: AHashMap<String, Any>| {
            let mut h = new_fingerprint_hasher();
            Any::Object(Box::new(m)).shash(&mut h);
            h.finish()
        };
        assert_eq!(hash_one(map_a), hash_one(map_b));
        assert_ne!(hash_one(map_c), {
            let mut m = AHashMap::default();
            m.insert("type".to_string(), Any::String("LinkedPage".into()));
            m.insert("pageId".to_string(), Any::String("doc-1".into()));
            m.insert("flag".to_string(), Any::True);
            hash_one(m)
        });
    }

    #[test]
    fn node_fingerprint_tracks_callout_icon_style_env_and_external_inputs() {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).expect("fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("window");

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let titles = BTreeMap::new();
                let images = HashMap::new();
                let snap = PageSnapshot {
                    doc_id: "doc:fp-test".into(),
                    root: None,
                    detached: Vec::new(),
                    surface_ref_registration: Default::default(),
                    lookup: Default::default(),
                };
                let db_state = crate::database::DatabaseFlowState::default();
                let empty_set = BTreeSet::new();
                let embed_states = HashMap::new();
                let container_style = ContainerTextStyle::default();

                let mut base_callout = make_node(
                    "co-1",
                    "affine:callout",
                    BlockContent::Callout {
                        icon: "Info".into(),
                        text: rich("Callout", false),
                        background_color: Some("blue".into()),
                    },
                );
                base_callout.props.insert(
                    "prop:icon".into(),
                    json!({"type": "affine-icon", "color": "--affine-v2-icon-primary"}),
                );

                let compute =
                    |node: &BlockNode,
                     width: f32,
                     list_depth: usize,
                     align: TextAlign,
                     theme: PlaygroundTheme,
                     direction: Direction,
                     typography: Option<EditorTypography>,
                     form_factor: FormFactor,
                     text_color_override: Option<Hsla>,
                     caption_draft: Option<&CaptionDraft>,
                     equation_draft: Option<&EquationDraft>,
                     embed_card_state: Option<EmbedCardState>| {
                        let mut embeds = embed_states.clone();
                        if let Some(st) = embed_card_state {
                            embeds.insert(node.id.clone(), st);
                        }
                        let input = FlowInput {
                            typography,
                            snapshot: &snap,
                            width,
                            theme,
                            page_titles: &titles,
                            images: &images,
                            pdf_previews: None,
                            doc_directory: None,
                            equation_draft,
                            env_rev: 1,
                            direction,
                            locale: ui_i18n::Locale::En,
                            form_factor,
                            default_code_line_numbers: None,
                            utc_offset_minutes: 0,
                            utc_offset_at: None,
                        };
                        let pass = FlowPass {
                            resolved_fonts: Default::default(),
                            dirty: None,
                            input: &input,
                            palette: theme.palette(),
                            window,
                            direction,
                            previous: ui::collections::FxHashMap::default(),
                            next: ui::collections::FxHashMap::default(),
                            mention_blocks: BTreeSet::new(),
                            has_embedded_doc: false,
                            has_callout: false,
                            folded_ids: BTreeSet::new(),
                            database_state: &db_state,
                            database_hits: HashMap::new(),
                            database_accessibility: HashMap::new(),
                            database_authoring_hits: HashMap::new(),
                            database_popover_anchors: HashMap::new(),
                            database_active_cells: HashMap::new(),
                            database_overflow_tabs: HashMap::new(),
                            database_view_tabs_max_scroll: HashMap::new(),
                            code_preview_blocks: &empty_set,
                            local_collapsed: &empty_set,
                            local_expanded: &empty_set,
                            focused_table_block: None,
                            embed_states: &embeds,
                            embeds_shielded: false,
                            text_color_override,
                            container_text_style: &container_style,
                            image_resize_preview: None,
                            caption_draft,
                            blocks: Vec::new(),
                            stats: super::super::FlowStats::default(),
                            y: 0.0,
                            pending_margin: None,
                            exact_int_y: true,
                            embed_depth: 0,
                            visited_embeds: BTreeSet::new(),
                            text_preedit: None,
                        };
                        pass.node_fingerprint_hash(node, width, list_depth, align)
                    };

                let base_fp = compute(
                    &base_callout,
                    600.0,
                    0,
                    TextAlign::Left,
                    PlaygroundTheme::Light,
                    Direction::Ltr,
                    None,
                    FormFactor::Desktop,
                    None,
                    None,
                    None,
                    None,
                );

                let mut alt_icon_type = base_callout.clone();
                alt_icon_type.props.insert(
                    "prop:icon".into(),
                    json!({"type": "emoji", "color": "--affine-v2-icon-primary"}),
                );
                let mut alt_icon_color = base_callout.clone();
                alt_icon_color.props.insert(
                    "prop:icon".into(),
                    json!({"type": "affine-icon", "color": "--affine-v2-icon-activated"}),
                );
                let alt_caption = CaptionDraft {
                    block_id: "co-1".into(),
                    text: "draft".into(),
                };
                let alt_eq = EquationDraft::Block {
                    block_id: "co-1".into(),
                    latex: "x^2".into(),
                };

                let variants: [(&str, u64); 11] = [
                    (
                        "callout_icon_type",
                        compute(
                            &alt_icon_type,
                            600.0,
                            0,
                            TextAlign::Left,
                            PlaygroundTheme::Light,
                            Direction::Ltr,
                            None,
                            FormFactor::Desktop,
                            None,
                            None,
                            None,
                            None,
                        ),
                    ),
                    (
                        "callout_icon_color",
                        compute(
                            &alt_icon_color,
                            600.0,
                            0,
                            TextAlign::Left,
                            PlaygroundTheme::Light,
                            Direction::Ltr,
                            None,
                            FormFactor::Desktop,
                            None,
                            None,
                            None,
                            None,
                        ),
                    ),
                    (
                        "width",
                        compute(
                            &base_callout,
                            520.0,
                            0,
                            TextAlign::Left,
                            PlaygroundTheme::Light,
                            Direction::Ltr,
                            None,
                            FormFactor::Desktop,
                            None,
                            None,
                            None,
                            None,
                        ),
                    ),
                    (
                        "list_depth",
                        compute(
                            &base_callout,
                            600.0,
                            2,
                            TextAlign::Left,
                            PlaygroundTheme::Light,
                            Direction::Ltr,
                            None,
                            FormFactor::Desktop,
                            None,
                            None,
                            None,
                            None,
                        ),
                    ),
                    (
                        "align",
                        compute(
                            &base_callout,
                            600.0,
                            0,
                            TextAlign::Center,
                            PlaygroundTheme::Light,
                            Direction::Ltr,
                            None,
                            FormFactor::Desktop,
                            None,
                            None,
                            None,
                            None,
                        ),
                    ),
                    (
                        "theme",
                        compute(
                            &base_callout,
                            600.0,
                            0,
                            TextAlign::Left,
                            PlaygroundTheme::Dark,
                            Direction::Ltr,
                            None,
                            FormFactor::Desktop,
                            None,
                            None,
                            None,
                            None,
                        ),
                    ),
                    (
                        "direction_rtl",
                        compute(
                            &base_callout,
                            600.0,
                            0,
                            TextAlign::Left,
                            PlaygroundTheme::Light,
                            Direction::Rtl,
                            None,
                            FormFactor::Desktop,
                            None,
                            None,
                            None,
                            None,
                        ),
                    ),
                    (
                        "typography",
                        compute(
                            &base_callout,
                            600.0,
                            0,
                            TextAlign::Left,
                            PlaygroundTheme::Light,
                            Direction::Ltr,
                            Some(EditorTypography::new(EditorFontStyle::Serif, 18.0)),
                            FormFactor::Desktop,
                            None,
                            None,
                            None,
                            None,
                        ),
                    ),
                    (
                        "form_factor",
                        compute(
                            &base_callout,
                            600.0,
                            0,
                            TextAlign::Left,
                            PlaygroundTheme::Light,
                            Direction::Ltr,
                            None,
                            FormFactor::Phone,
                            None,
                            None,
                            None,
                            None,
                        ),
                    ),
                    (
                        "text_color_override",
                        compute(
                            &base_callout,
                            600.0,
                            0,
                            TextAlign::Left,
                            PlaygroundTheme::Light,
                            Direction::Ltr,
                            None,
                            FormFactor::Desktop,
                            Some(ui::rgb(0x112233).into()),
                            None,
                            None,
                            None,
                        ),
                    ),
                    (
                        "caption_draft",
                        compute(
                            &base_callout,
                            600.0,
                            0,
                            TextAlign::Left,
                            PlaygroundTheme::Light,
                            Direction::Ltr,
                            None,
                            FormFactor::Desktop,
                            None,
                            Some(&alt_caption),
                            None,
                            None,
                        ),
                    ),
                ];
                for (label, fp) in variants {
                    assert_ne!(base_fp, fp, "fingerprint must change for {label}");
                }
                let eq_fp = compute(
                    &base_callout,
                    600.0,
                    0,
                    TextAlign::Left,
                    PlaygroundTheme::Light,
                    Direction::Ltr,
                    None,
                    FormFactor::Desktop,
                    None,
                    None,
                    Some(&alt_eq),
                    None,
                );
                assert_ne!(base_fp, eq_fp, "fingerprint must change for equation_draft");

                let make_snap = |second_text: &str| PageSnapshot {
                    doc_id: "doc:reuse".into(),
                    surface_ref_registration: Default::default(),
                    detached: Vec::new(),
                    root: Some(BlockNode {
                        id: "page".into(),
                        flavour: "affine:page".into(),
                        version: Some(2),
                        props: BTreeMap::new(),
                        content: BlockContent::Page {
                            title: rich("Reuse", false),
                        },
                        children: vec![BlockNode {
                            id: "note".into(),
                            flavour: "affine:note".into(),
                            version: Some(1),
                            props: BTreeMap::new(),
                            content: BlockContent::Note {
                                display_mode: NoteDisplayMode::Both,
                                xywh: String::new(),
                                background: json!(""),
                                hidden: false,
                            },
                            children: vec![
                                make_node(
                                    "p1-long-heap-backed-body-cache-key-01",
                                    "affine:paragraph",
                                    BlockContent::Paragraph {
                                        kind: ParagraphType::Text,
                                        text: rich("unchanged", false),
                                        collapsed: false,
                                        text_align: None,
                                    },
                                ),
                                make_node(
                                    "p2-long-heap-backed-body-cache-key-02",
                                    "affine:paragraph",
                                    BlockContent::Paragraph {
                                        kind: ParagraphType::Text,
                                        text: rich(second_text, false),
                                        collapsed: false,
                                        text_align: None,
                                    },
                                ),
                            ],
                        }],
                    }),
                    lookup: Default::default(),
                };
                let snap_a = make_snap("v1");
                let snap_b = make_snap("v2");
                let input_a = FlowInput {
                    typography: None,
                    snapshot: &snap_a,
                    width: 600.0,
                    theme: PlaygroundTheme::Light,
                    page_titles: &titles,
                    images: &images,
                    pdf_previews: None,
                    doc_directory: None,
                    equation_draft: None,
                    env_rev: 1,
                    direction: Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    default_code_line_numbers: None,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                };
                let mut flow = BlockFlow::new();
                let first = flow.layout(&input_a, window);
                assert_eq!(first.stats.laid_out, 3);
                assert_eq!(first.stats.reused, 0);
                let p1_id = "p1-long-heap-backed-body-cache-key-01";
                let p2_id = "p2-long-heap-backed-body-cache-key-02";
                let p1_key_ptr_before = flow.bodies.get_key_value(p1_id).expect("p1").0.as_ptr();
                let p2_key_ptr_before = flow.bodies.get_key_value(p2_id).expect("p2").0.as_ptr();

                let input_b = FlowInput {
                    snapshot: &snap_b,
                    ..input_a
                };
                let second = flow.layout(&input_b, window);
                assert_eq!(second.stats.laid_out, 1);
                assert_eq!(second.stats.reused, 2);
                assert_eq!(
                    flow.bodies.get_key_value(p1_id).expect("p1").0.as_ptr(),
                    p1_key_ptr_before,
                    "unchanged heap-backed key must move from previous to next without reallocation"
                );
                assert_eq!(
                    flow.bodies.get_key_value(p2_id).expect("p2").0.as_ptr(),
                    p2_key_ptr_before,
                    "changed heap-backed key must also reuse its existing SharedString allocation"
                );
                assert!(
                    flow.bodies.contains_key("\u{0}title"),
                    "inline title key must be present in next"
                );
            })
            .expect("update");
        });
    }

    #[test]
    fn node_fingerprint_tracks_extra_props_database_state_and_container_style() {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).expect("fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("window");

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let titles = BTreeMap::new();
                let images = HashMap::new();
                let snap = PageSnapshot {
                    doc_id: "doc:extra".into(),
                    root: None,
                    detached: Vec::new(),
                    surface_ref_registration: Default::default(),
                    lookup: Default::default(),
                };
                let fp_of = |node: &BlockNode,
                             db_state: &crate::database::DatabaseFlowState,
                             code_preview: &BTreeSet<String>,
                             focused_table: Option<&str>,
                             embed_states: &HashMap<String, EmbedCardState>,
                             image_preview: Option<(&str, f32, f32)>,
                             container_style: &ContainerTextStyle,
                             default_code_ln: Option<bool>| {
                    let input = FlowInput {
                        typography: None,
                        snapshot: &snap,
                        width: 600.0,
                        theme: PlaygroundTheme::Light,
                        page_titles: &titles,
                        images: &images,
                        pdf_previews: None,
                        doc_directory: None,
                        equation_draft: None,
                        env_rev: 1,
                        direction: Direction::Ltr,
                        locale: ui_i18n::Locale::En,
                        form_factor: FormFactor::Desktop,
                        default_code_line_numbers: default_code_ln,
                        utc_offset_minutes: 0,
                        utc_offset_at: None,
                    };
                    let empty = BTreeSet::new();
                    let pass = FlowPass {
                        resolved_fonts: Default::default(),
                        dirty: None,
                        input: &input,
                        palette: PlaygroundTheme::Light.palette(),
                        window,
                        direction: Direction::Ltr,
                        previous: ui::collections::FxHashMap::default(),
                        next: ui::collections::FxHashMap::default(),
                        mention_blocks: BTreeSet::new(),
                        has_embedded_doc: false,
                        has_callout: false,
                        folded_ids: BTreeSet::new(),
                        database_state: db_state,
                        database_hits: HashMap::new(),
                        database_accessibility: HashMap::new(),
                        database_authoring_hits: HashMap::new(),
                        database_popover_anchors: HashMap::new(),
                        database_active_cells: HashMap::new(),
                        database_overflow_tabs: HashMap::new(),
                        database_view_tabs_max_scroll: HashMap::new(),
                        code_preview_blocks: code_preview,
                        local_collapsed: &empty,
                        local_expanded: &empty,
                        focused_table_block: focused_table,
                        embed_states,
                        embeds_shielded: false,
                        text_color_override: None,
                        container_text_style: container_style,
                        image_resize_preview: image_preview,
                        caption_draft: None,
                        blocks: Vec::new(),
                        stats: super::super::FlowStats::default(),
                        y: 0.0,
                        pending_margin: None,
                        exact_int_y: true,
                        embed_depth: 0,
                        visited_embeds: BTreeSet::new(),
                        text_preedit: None,
                    };
                    pass.node_fingerprint_hash(node, 600.0, 0, TextAlign::Left)
                };

                let default_db = crate::database::DatabaseFlowState::default();
                let empty_set = BTreeSet::new();
                let empty_embeds = HashMap::new();
                let default_cs = ContainerTextStyle::default();

                // Bookmark prop:style
                let bm_a = make_node(
                    "bm-1",
                    "affine:bookmark",
                    BlockContent::Bookmark {
                        url: "https://example.com".into(),
                        title: None,
                        description: None,
                        caption: String::new(),
                    },
                );
                let mut bm_b = bm_a.clone();
                bm_b.props.insert("prop:style".into(), json!("vertical"));
                assert_ne!(
                    fp_of(
                        &bm_a,
                        &default_db,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    ),
                    fp_of(
                        &bm_b,
                        &default_db,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    ),
                );

                // Code prop:lineNumber, prop:collapsed, default_code_line_numbers, code_preview_blocks
                let code_a = make_node(
                    "code-1",
                    "affine:code",
                    BlockContent::Code {
                        language: "mermaid".into(),
                        wrap: false,
                        text: "graph TD; A-->B;".into(),
                        caption: String::new(),
                    },
                );
                let mut code_ln = code_a.clone();
                code_ln.props.insert("prop:lineNumber".into(), json!(true));
                let mut code_col = code_a.clone();
                code_col.props.insert("prop:collapsed".into(), json!(true));
                let preview_set = BTreeSet::from(["code-1".to_string()]);
                let base_code_fp = fp_of(
                    &code_a,
                    &default_db,
                    &empty_set,
                    None,
                    &empty_embeds,
                    None,
                    &default_cs,
                    None,
                );
                assert_ne!(
                    base_code_fp,
                    fp_of(
                        &code_ln,
                        &default_db,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    )
                );
                assert_ne!(
                    base_code_fp,
                    fp_of(
                        &code_col,
                        &default_db,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    )
                );
                assert_ne!(
                    base_code_fp,
                    fp_of(
                        &code_a,
                        &default_db,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        Some(false)
                    )
                );
                assert_ne!(
                    base_code_fp,
                    fp_of(
                        &code_a,
                        &default_db,
                        &preview_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    )
                );

                // Table focus & image resize preview & ExternalEmbed card state & ContainerTextStyle
                let tbl = make_node(
                    "t-1",
                    "affine:table",
                    BlockContent::Table(TableData::default()),
                );
                assert_ne!(
                    fp_of(
                        &tbl,
                        &default_db,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    ),
                    fp_of(
                        &tbl,
                        &default_db,
                        &empty_set,
                        Some("t-1"),
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    ),
                );
                let img = make_node(
                    "img-1",
                    "affine:image",
                    BlockContent::Image {
                        source_id: "s".into(),
                        width: None,
                        height: None,
                        caption: String::new(),
                        text_align: None,
                    },
                );
                assert_ne!(
                    fp_of(
                        &img,
                        &default_db,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    ),
                    fp_of(
                        &img,
                        &default_db,
                        &empty_set,
                        None,
                        &empty_embeds,
                        Some(("img-1", 200.0, 120.0)),
                        &default_cs,
                        None
                    ),
                );
                let ext = make_node(
                    "ext-1",
                    "affine:embed-youtube",
                    BlockContent::ExternalEmbed {
                        kind: ExternalEmbedKind::Youtube,
                        url: "https://example.com".into(),
                        title: None,
                        description: None,
                        html: None,
                        caption: String::new(),
                    },
                );
                let active_embeds = HashMap::from([("ext-1".to_string(), EmbedCardState::Active)]);
                assert_ne!(
                    fp_of(
                        &ext,
                        &default_db,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    ),
                    fp_of(
                        &ext,
                        &default_db,
                        &empty_set,
                        None,
                        &active_embeds,
                        None,
                        &default_cs,
                        None
                    ),
                );
                let italic_cs = ContainerTextStyle {
                    italic: true,
                    ..ContainerTextStyle::default()
                };
                assert_ne!(
                    fp_of(
                        &ext,
                        &default_db,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    ),
                    fp_of(
                        &ext,
                        &default_db,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &italic_cs,
                        None
                    ),
                );

                // Database UI state + clock day boundary + mobile_readonly
                let db_node = make_node(
                    "db-1",
                    "affine:database",
                    BlockContent::Database(DatabaseData::default()),
                );
                let db_base_fp = fp_of(
                    &db_node,
                    &default_db,
                    &empty_set,
                    None,
                    &empty_embeds,
                    None,
                    &default_cs,
                    None,
                );
                let mut db_day = crate::database::DatabaseFlowState::default();
                db_day.set_calendar_selected_day("db-1", Some(42));
                let mut db_next_day = crate::database::DatabaseFlowState::default();
                db_next_day.clock_ms = 86_400_000;
                let mut db_ro = crate::database::DatabaseFlowState::default();
                db_ro.mobile_readonly = true;
                assert_ne!(
                    db_base_fp,
                    fp_of(
                        &db_node,
                        &db_day,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    )
                );
                assert_ne!(
                    db_base_fp,
                    fp_of(
                        &db_node,
                        &db_next_day,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    )
                );
                assert_ne!(
                    db_base_fp,
                    fp_of(
                        &db_node,
                        &db_ro,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    )
                );
                // Clearing UI state back to default restores exact base fingerprint.
                db_day.set_calendar_selected_day("db-1", None);
                assert_eq!(
                    db_base_fp,
                    fp_of(
                        &db_node,
                        &db_day,
                        &empty_set,
                        None,
                        &empty_embeds,
                        None,
                        &default_cs,
                        None
                    )
                );
            })
            .expect("update");
        });
    }

    #[test]
    fn env_fingerprint_hash_changes_on_font_cache_key_and_scale_factor_change() {
        use std::borrow::Cow;

        let make_app = |scale_factor: f32, font_bytes: &'static [u8]| {
            let platform = HeadlessPlatform::new(800, 600, scale_factor);
            let app = Application::with_platform(platform).run_embedded(move |cx| {
                cx.text_system()
                    .add_fonts(vec![Cow::Borrowed(font_bytes)])
                    .unwrap();
            });
            let win = app
                .update(|cx| {
                    cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                })
                .expect("window");
            (app, win)
        };

        let titles = BTreeMap::new();
        let images = HashMap::new();
        let snap = PageSnapshot {
            doc_id: "doc:env-fp".into(),
            root: None,
            detached: Vec::new(),
            surface_ref_registration: Default::default(),
            lookup: Default::default(),
        };
        let input = FlowInput {
            typography: None,
            snapshot: &snap,
            width: 600.0,
            theme: PlaygroundTheme::Light,
            page_titles: &titles,
            images: &images,
            pdf_previews: None,
            doc_directory: None,
            equation_draft: None,
            env_rev: 1,
            direction: Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: FormFactor::Desktop,
            default_code_line_numbers: None,
            utc_offset_minutes: 0,
            utc_offset_at: None,
        };
        let env_fp = |window: &ui::Window| {
            let db_state = crate::database::DatabaseFlowState::default();
            let empty = BTreeSet::new();
            let empty_embeds = HashMap::new();
            let cs = ContainerTextStyle::default();
            let pass = FlowPass {
                resolved_fonts: Default::default(),
                dirty: None,
                input: &input,
                palette: PlaygroundTheme::Light.palette(),
                window,
                direction: Direction::Ltr,
                previous: ui::collections::FxHashMap::default(),
                next: ui::collections::FxHashMap::default(),
                mention_blocks: BTreeSet::new(),
                has_embedded_doc: false,
                has_callout: false,
                folded_ids: BTreeSet::new(),
                database_state: &db_state,
                database_hits: HashMap::new(),
                database_accessibility: HashMap::new(),
                database_authoring_hits: HashMap::new(),
                database_popover_anchors: HashMap::new(),
                database_active_cells: HashMap::new(),
                database_overflow_tabs: HashMap::new(),
                database_view_tabs_max_scroll: HashMap::new(),
                code_preview_blocks: &empty,
                local_collapsed: &empty,
                local_expanded: &empty,
                focused_table_block: None,
                embed_states: &empty_embeds,
                embeds_shielded: false,
                text_color_override: None,
                container_text_style: &cs,
                image_resize_preview: None,
                caption_draft: None,
                blocks: Vec::new(),
                stats: super::super::FlowStats::default(),
                y: 0.0,
                pending_margin: None,
                exact_int_y: true,
                embed_depth: 0,
                visited_embeds: BTreeSet::new(),
                text_preedit: None,
            };
            pass.env_fingerprint_hash()
        };

        let fonts = crate::theme::bundled_font_bytes();
        let (app_1x, win_1x) = make_app(1.0, fonts[1]);
        let (app_1x_other, win_1x_other) = make_app(1.0, fonts[1]);
        let (app_2x, win_2x) = make_app(2.0, fonts[1]);

        let fp_base = app_1x.update(|cx| win_1x.update(cx, |_, w, _| env_fp(w)).unwrap());
        let fp_repeat = app_1x.update(|cx| win_1x.update(cx, |_, w, _| env_fp(w)).unwrap());
        assert_eq!(fp_base, fp_repeat);

        // Same TextSystem & scale factor, after add_fonts increments font_generation.
        let fp_add_fonts = app_1x.update(|cx| {
            cx.text_system()
                .add_fonts(vec![Cow::Borrowed(fonts[0])])
                .unwrap();
            win_1x.update(cx, |_, w, _| env_fp(w)).unwrap()
        });

        let fp_other_ts =
            app_1x_other.update(|cx| win_1x_other.update(cx, |_, w, _| env_fp(w)).unwrap());
        let fp_dpr_2x = app_2x.update(|cx| win_2x.update(cx, |_, w, _| env_fp(w)).unwrap());

        let cases = [
            ("add_fonts", fp_base, fp_add_fonts),
            ("other_text_system", fp_base, fp_other_ts),
            ("scale_factor_2x", fp_base, fp_dpr_2x),
            ("other_ts_vs_scale_factor_2x", fp_other_ts, fp_dpr_2x),
        ];
        for (label, a, b) in cases {
            assert_ne!(a, b, "{label}: env_fingerprint_hash must differ");
        }
    }

    #[test]
    fn rich_text_structural_hash_distinguishes_delta_variants() {
        let hash_rt = |rt: &RichText| {
            let mut h = new_fingerprint_hasher();
            rt.shash(&mut h);
            h.finish()
        };
        let empty_delta = RichText {
            plain: "hello".into(),
            delta: Vec::new(),
        };
        let single_plain = RichText {
            plain: "hello".into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text("hello".into()),
                format: None,
            }],
        };
        let single_empty_format = RichText {
            plain: "hello".into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text("hello".into()),
                format: Some(TextAttributes::default()),
            }],
        };
        let single_mismatched_str = RichText {
            plain: "hello".into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text("world".into()),
                format: None,
            }],
        };
        let multi_op = RichText {
            plain: "hello".into(),
            delta: vec![
                TextDeltaOp::Insert {
                    insert: TextInsert::Text("he".into()),
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text("llo".into()),
                    format: None,
                },
            ],
        };
        let variants = [
            ("empty_delta", hash_rt(&empty_delta)),
            ("single_plain", hash_rt(&single_plain)),
            ("single_empty_format", hash_rt(&single_empty_format)),
            ("single_mismatched_str", hash_rt(&single_mismatched_str)),
            ("multi_op", hash_rt(&multi_op)),
        ];
        for i in 0..variants.len() {
            for j in (i + 1)..variants.len() {
                assert_ne!(
                    variants[i].1, variants[j].1,
                    "RichText hash collision between {} and {}",
                    variants[i].0, variants[j].0
                );
            }
        }
    }

    #[test]
    fn paragraph_and_list_fast_path_matches_general_path_for_all_variants() {
        use crate::directory::{EditorDocMode, EditorDocSummary, InMemoryDocDirectory};

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).expect("fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("window");

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let titles = BTreeMap::new();
                let images = HashMap::new();
                let embeds = HashMap::new();
                let db_state = crate::database::DatabaseFlowState::default();
                let empty_set = BTreeSet::new();
                let container_style = ContainerTextStyle::default();
                let snap = PageSnapshot {
                    doc_id: "doc:parity".into(),
                    root: None,
                    detached: Vec::new(),
                    surface_ref_registration: Default::default(),
                    lookup: Default::default(),
                };
                let mut dir = InMemoryDocDirectory::default();
                dir.upsert(EditorDocSummary {
                    id: "ref-page".into(),
                    title: "Linked Page".into(),
                    mode: EditorDocMode::Page,
                    updated_at_ms: 100,
                });

                let latex_rt = RichText {
                    plain: " ".into(),
                    delta: vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(TextAttributes::from([(
                            "latex".into(),
                            Any::String("x^2".into()),
                        )])),
                    }],
                };
                let mut mention_obj = AHashMap::default();
                mention_obj.insert("member".into(), Any::String("user-1".into()));
                let mention_rt = RichText {
                    plain: " ".into(),
                    delta: vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(TextAttributes::from([(
                            "mention".into(),
                            Any::Object(Box::new(mention_obj)),
                        )])),
                    }],
                };
                let mut ref_obj = AHashMap::default();
                ref_obj.insert("pageId".into(), Any::String("ref-page".into()));
                let ref_rt = RichText {
                    plain: " ".into(),
                    delta: vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(TextAttributes::from([(
                            "reference".into(),
                            Any::Object(Box::new(ref_obj)),
                        )])),
                    }],
                };

                let cases: Vec<(&str, BlockNode)> = vec![
                    (
                        "paragraph_empty",
                        make_node(
                            "p-empty",
                            "affine:paragraph",
                            BlockContent::Paragraph {
                                kind: ParagraphType::Text,
                                text: RichText::default(),
                                collapsed: false,
                                text_align: None,
                            },
                        ),
                    ),
                    (
                        "paragraph_plain",
                        make_node(
                            "p-plain",
                            "affine:paragraph",
                            BlockContent::Paragraph {
                                kind: ParagraphType::Text,
                                text: rich("plain paragraph", false),
                                collapsed: false,
                                text_align: Some(TextAlign::Center),
                            },
                        ),
                    ),
                    (
                        "paragraph_with_children",
                        BlockNode {
                            children: vec![make_node(
                                "p-child",
                                "affine:paragraph",
                                BlockContent::Paragraph {
                                    kind: ParagraphType::Text,
                                    text: rich("nested child", false),
                                    collapsed: false,
                                    text_align: None,
                                },
                            )],
                            ..make_node(
                                "p-parent",
                                "affine:paragraph",
                                BlockContent::Paragraph {
                                    kind: ParagraphType::Text,
                                    text: rich("parent paragraph", false),
                                    collapsed: false,
                                    text_align: None,
                                },
                            )
                        },
                    ),
                    (
                        "paragraph_bold",
                        make_node(
                            "p-bold",
                            "affine:paragraph",
                            BlockContent::Paragraph {
                                kind: ParagraphType::Text,
                                text: rich("bold paragraph", true),
                                collapsed: false,
                                text_align: None,
                            },
                        ),
                    ),
                    (
                        "paragraph_heading_collapsed",
                        make_node(
                            "p-h1",
                            "affine:paragraph",
                            BlockContent::Paragraph {
                                kind: ParagraphType::H1,
                                text: rich("Heading", false),
                                collapsed: true,
                                text_align: None,
                            },
                        ),
                    ),
                    (
                        "paragraph_inline_latex",
                        make_node(
                            "p-latex",
                            "affine:paragraph",
                            BlockContent::Paragraph {
                                kind: ParagraphType::Text,
                                text: latex_rt,
                                collapsed: false,
                                text_align: None,
                            },
                        ),
                    ),
                    (
                        "paragraph_mention",
                        make_node(
                            "p-mention",
                            "affine:paragraph",
                            BlockContent::Paragraph {
                                kind: ParagraphType::Text,
                                text: mention_rt,
                                collapsed: false,
                                text_align: None,
                            },
                        ),
                    ),
                    (
                        "paragraph_reference",
                        make_node(
                            "p-ref",
                            "affine:paragraph",
                            BlockContent::Paragraph {
                                kind: ParagraphType::Text,
                                text: ref_rt,
                                collapsed: false,
                                text_align: None,
                            },
                        ),
                    ),
                    (
                        "list_bulleted",
                        make_node(
                            "l-bullet",
                            "affine:list",
                            BlockContent::List {
                                kind: ListType::Bulleted,
                                checked: false,
                                collapsed: false,
                                text: rich("bullet", false),
                                order: None,
                                numbered_index: None,
                                text_align: None,
                            },
                        ),
                    ),
                    (
                        "list_todo_checked",
                        make_node(
                            "l-todo",
                            "affine:list",
                            BlockContent::List {
                                kind: ListType::Todo,
                                checked: true,
                                collapsed: false,
                                text: rich("todo item", false),
                                order: None,
                                numbered_index: None,
                                text_align: Some(TextAlign::Right),
                            },
                        ),
                    ),
                    (
                        "list_numbered",
                        make_node(
                            "l-num",
                            "affine:list",
                            BlockContent::List {
                                kind: ListType::Numbered,
                                checked: false,
                                collapsed: false,
                                text: rich("step", false),
                                order: Some(3),
                                numbered_index: Some(4),
                                text_align: None,
                            },
                        ),
                    ),
                    (
                        "list_toggle_collapsed",
                        make_node(
                            "l-toggle",
                            "affine:list",
                            BlockContent::List {
                                kind: ListType::Toggle,
                                checked: false,
                                collapsed: true,
                                text: rich("toggle", false),
                                order: None,
                                numbered_index: None,
                                text_align: None,
                            },
                        ),
                    ),
                ];

                let local_collapsed = BTreeSet::from(["p-plain".to_string()]);
                let local_expanded = BTreeSet::from(["p-h1".to_string()]);
                let preedit = super::super::TextPreedit {
                    block_id: "p-plain".into(),
                    text: rich("ime", false),
                    hidden_blocks: Vec::new(),
                };
                let eq_draft = EquationDraft::Inline {
                    block_id: "p-plain".into(),
                    utf16_offset: 0,
                    latex: "a+b".into(),
                };
                let cap_draft = CaptionDraft {
                    block_id: "p-plain".into(),
                    text: "cap".into(),
                };

                for (name, node) in &cases {
                    for use_dir in [false, true] {
                        for with_local_fold in [false, true] {
                            for with_preedit in [false, true] {
                                for with_eq_draft in [false, true] {
                                    for with_cap_draft in [false, true] {
                                        for with_img_preview in [false, true] {
                                            let input = FlowInput {
                                                typography: None,
                                                snapshot: &snap,
                                                width: 600.0,
                                                theme: PlaygroundTheme::Light,
                                                page_titles: &titles,
                                                images: &images,
                                                pdf_previews: None,
                                                doc_directory: use_dir
                                                    .then_some(&dir as &dyn crate::directory::WorkspaceDocDirectory),
                                                equation_draft: with_eq_draft.then_some(&eq_draft),
                                                env_rev: 1,
                                                direction: Direction::Ltr,
                                                locale: ui_i18n::Locale::En,
                                                form_factor: FormFactor::Desktop,
                                                default_code_line_numbers: None,
                                                utc_offset_minutes: 480,
                                                utc_offset_at: None,
                                            };
                                            let pass = FlowPass {
                                                resolved_fonts: Default::default(),
                                                dirty: None,
                                                input: &input,
                                                palette: PlaygroundTheme::Light.palette(),
                                                window,
                                                direction: Direction::Ltr,
                                                previous: ui::collections::FxHashMap::default(),
                                                next: ui::collections::FxHashMap::default(),
                                                mention_blocks: BTreeSet::new(),
                                                has_embedded_doc: false,
                                                has_callout: false,
                                                folded_ids: BTreeSet::new(),
                                                database_state: &db_state,
                                                database_hits: HashMap::new(),
                                                database_accessibility: HashMap::new(),
                                                database_authoring_hits: HashMap::new(),
                                                database_popover_anchors: HashMap::new(),
                                                database_active_cells: HashMap::new(),
                                                database_overflow_tabs: HashMap::new(),
                                                database_view_tabs_max_scroll: HashMap::new(),
                                                code_preview_blocks: &empty_set,
                                                local_collapsed: if with_local_fold {
                                                    &local_collapsed
                                                } else {
                                                    &empty_set
                                                },
                                                local_expanded: if with_local_fold {
                                                    &local_expanded
                                                } else {
                                                    &empty_set
                                                },
                                                focused_table_block: None,
                                                embed_states: &embeds,
                                                embeds_shielded: false,
                                                text_color_override: None,
                                                container_text_style: &container_style,
                                                image_resize_preview: with_img_preview
                                                    .then_some(("p-plain", 320.0, 200.0)),
                                                caption_draft: with_cap_draft.then_some(&cap_draft),
                                                blocks: Vec::new(),
                                                stats: super::super::FlowStats::default(),
                                                y: 0.0,
                                                pending_margin: None,
                                                exact_int_y: true,
                                                embed_depth: 0,
                                                visited_embeds: BTreeSet::new(),
                                                text_preedit: with_preedit.then_some(&preedit),
                                            };
                                            let env_fp = pass.env_fingerprint_hash();
                                            let fast = pass.node_fingerprint_hash_with_env(
                                                node,
                                                600.0,
                                                1,
                                                TextAlign::Left,
                                                env_fp,
                                            );
                                            let general = pass.node_fingerprint_hash_with_env_general(
                                                node,
                                                600.0,
                                                1,
                                                TextAlign::Left,
                                                env_fp,
                                            );
                                            assert_eq!(
                                                fast, general,
                                                "{name} (dir={use_dir}, fold={with_local_fold}, preedit={with_preedit}, eq={with_eq_draft}, cap={with_cap_draft}, img={with_img_preview})"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            })
            .expect("update");
        });
    }

    #[test]
    fn fingerprint_hasher_avoids_length_xor_tail_and_absorbing_collisions() {
        fn hash_val<T: Hash + ?Sized>(v: &T) -> u64 {
            let mut h = new_fingerprint_hasher();
            v.hash(&mut h);
            h.finish()
        }
        fn hash_rt(rt: &RichText) -> u64 {
            let mut h = new_fingerprint_hasher();
            rt.shash(&mut h);
            h.finish()
        }
        assert_ne!(hash_val("abaaaaaaa"), hash_val("abaaaaaaaa"));
        // Regression pair from fixed-seed fallback hashing.
        assert_ne!(hash_val("FSAKge uajKyowfN"), hash_val("fviiNph0#{jk{b'd"));

        // Regression sentinels from fixed-seed hashers that absorbed earlier state.
        const PRIOR_SPONGE_SEED: u64 = 0xc0ac_29b7_c97c_50dd;
        assert_ne!(
            hash_val(&(1u64, PRIOR_SPONGE_SEED)),
            hash_val(&(2u64, PRIOR_SPONGE_SEED))
        );
        const PRIOR_MIXER_SENTINEL: u64 = 0x8ebc_6af0_9c88_c6e3;
        assert_ne!(
            hash_val(&("prefix-a", PRIOR_MIXER_SENTINEL)),
            hash_val(&("prefix-b", PRIOR_MIXER_SENTINEL))
        );

        let binary_attr = || {
            TextAttributes::from([(
                "unknown".into(),
                Any::Binary(0x3f84_d5b5_b547_0917_u64.to_ne_bytes().to_vec()),
            )])
        };
        let cat_rt = RichText {
            plain: "cat".into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text("cat".into()),
                format: Some(binary_attr()),
            }],
        };
        let dog_rt = RichText {
            plain: "dog".into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text("dog".into()),
                format: Some(binary_attr()),
            }],
        };
        assert_ne!(hash_rt(&cat_rt), hash_rt(&dog_rt));

        let mut embed_items = vec![Any::True; 15];
        embed_items.push(Any::from(-3604.8589590882025_f64));
        let make_embed_rt = |prefix: &str| RichText {
            plain: prefix.into(),
            delta: vec![
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(prefix.into()),
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Embed(embed_items.clone()),
                    format: None,
                },
            ],
        };
        assert_ne!(
            hash_rt(&make_embed_rt("Pay acct 123")),
            hash_rt(&make_embed_rt("Pay acct 999"))
        );

        for len in 1usize..=32 {
            let mut tail_a = vec![b'a'; len];
            let mut tail_b = vec![b'a'; len];
            tail_b[len - 1] = b'b';
            assert_ne!(
                hash_val(&("p1", tail_a.as_slice())),
                hash_val(&("p2", tail_a.as_slice())),
                "prefix absorbed at len {len}"
            );
            assert_ne!(
                hash_val(&("p1", tail_a.as_slice())),
                hash_val(&("p1", tail_b.as_slice())),
                "tail byte ignored at len {len}"
            );
            tail_a.push(b'a');
            assert_ne!(
                hash_val(&("p1", tail_a.as_slice())),
                hash_val(&("p1", tail_b.as_slice())),
                "length-xor tail collision at len {len}"
            );
        }
    }

    #[test]
    fn block_flow_layout_recomputes_on_tail_and_binary_attr_edits() {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).expect("fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("window");

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let titles = BTreeMap::new();
                let images = HashMap::new();
                let make_snap = |text: RichText| PageSnapshot {
                    doc_id: "doc:collision-guard".into(),
                    surface_ref_registration: Default::default(),
                    detached: Vec::new(),
                    root: Some(BlockNode {
                        id: "page".into(),
                        flavour: "affine:page".into(),
                        version: Some(2),
                        props: BTreeMap::new(),
                        content: BlockContent::Page {
                            title: rich("Title", false),
                        },
                        children: vec![BlockNode {
                            id: "note".into(),
                            flavour: "affine:note".into(),
                            version: Some(1),
                            props: BTreeMap::new(),
                            content: BlockContent::Note {
                                display_mode: NoteDisplayMode::Both,
                                xywh: String::new(),
                                background: json!(""),
                                hidden: false,
                            },
                            children: vec![make_node(
                                "p1",
                                "affine:paragraph",
                                BlockContent::Paragraph {
                                    kind: ParagraphType::Text,
                                    text,
                                    collapsed: false,
                                    text_align: None,
                                },
                            )],
                        }],
                    }),
                    lookup: Default::default(),
                };
                fn make_input<'a>(
                    snap: &'a PageSnapshot,
                    titles: &'a BTreeMap<String, String>,
                    images: &'a HashMap<String, super::super::ImageSlot>,
                ) -> FlowInput<'a> {
                    FlowInput {
                        typography: None,
                        snapshot: snap,
                        width: 600.0,
                        theme: PlaygroundTheme::Light,
                        page_titles: titles,
                        images,
                        pdf_previews: None,
                        doc_directory: None,
                        equation_draft: None,
                        env_rev: 1,
                        direction: Direction::Ltr,
                        locale: ui_i18n::Locale::En,
                        form_factor: FormFactor::Desktop,
                        default_code_line_numbers: None,
                        utc_offset_minutes: 0,
                        utc_offset_at: None,
                    }
                }

                let with_binary_attr = |s: &str| RichText {
                    plain: s.into(),
                    delta: vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text(s.into()),
                        format: Some(TextAttributes::from([(
                            "unknown".into(),
                            Any::Binary(0x3f84_d5b5_b547_0917_u64.to_ne_bytes().to_vec()),
                        )])),
                    }],
                };
                let pairs = [
                    (
                        "tail_len_9_10",
                        rich("abaaaaaaa", false),
                        rich("abaaaaaaaa", false),
                    ),
                    (
                        "binary_attr_cat_dog",
                        with_binary_attr("cat"),
                        with_binary_attr("dog"),
                    ),
                    (
                        "fixed_seed_ascii_16",
                        rich("FSAKge uajKyowfN", false),
                        rich("fviiNph0#{jk{b'd", false),
                    ),
                ];
                for (name, rt_a, rt_b) in pairs {
                    let snap_a = make_snap(rt_a);
                    let snap_b = make_snap(rt_b);
                    let in_a = make_input(&snap_a, &titles, &images);
                    let in_b = make_input(&snap_b, &titles, &images);

                    let mut flow = BlockFlow::new();
                    let _ = flow.layout(&in_a, window);

                    let forward = flow.layout(&in_b, window);
                    let cold_b = BlockFlow::new().layout(&in_b, window);
                    assert_eq!(forward.stats.laid_out, 1, "{name} forward");
                    let fwd_blk = forward.block("p1").expect("p1");
                    let cold_b_blk = cold_b.block("p1").expect("p1");
                    assert_eq!(fwd_blk.body.plain, cold_b_blk.body.plain, "{name} forward");
                    assert_eq!(
                        fwd_blk.body.plain.encode_utf16().count(),
                        cold_b_blk.body.plain.encode_utf16().count(),
                        "{name} forward utf16"
                    );

                    let backward = flow.layout(&in_a, window);
                    let cold_a = BlockFlow::new().layout(&in_a, window);
                    assert_eq!(backward.stats.laid_out, 1, "{name} backward");
                    let bwd_blk = backward.block("p1").expect("p1");
                    let cold_a_blk = cold_a.block("p1").expect("p1");
                    assert_eq!(bwd_blk.body.plain, cold_a_blk.body.plain, "{name} backward");
                    assert_eq!(
                        bwd_blk.body.plain.encode_utf16().count(),
                        cold_a_blk.body.plain.encode_utf16().count(),
                        "{name} backward utf16"
                    );
                }
            })
            .expect("update");
        });
    }

    #[test]
    fn attachment_fingerprint_audio_host_flag_applies_only_to_audio_attachments() {
        use std::sync::Arc;

        use crate::block_flow::{
            AudioPlaybackHost, AudioPlaybackKey, AudioPlaybackSnapshot, AudioProbeResult,
            AudioResourceKey, register_audio_playback_host,
        };

        struct StubAudioPlaybackHost;

        impl AudioPlaybackHost for StubAudioPlaybackHost {
            fn probe_audio(
                &self,
                _key: &AudioResourceKey,
                _mime_type: &str,
                _bytes: &Arc<Vec<u8>>,
            ) -> AudioProbeResult {
                AudioProbeResult::Pending
            }

            fn play(
                &self,
                _key: &AudioPlaybackKey,
                _mime_type: &str,
                _bytes: &Arc<Vec<u8>>,
                _position_secs: f64,
                _rate: f32,
            ) {
            }

            fn pause(&self, _key: &AudioPlaybackKey) {}
            fn stop(&self, _key: &AudioPlaybackKey) {}
            fn seek(&self, _key: &AudioPlaybackKey, _position_secs: f64) {}
            fn set_rate(&self, _key: &AudioPlaybackKey, _rate: f32) {}

            fn playback_snapshot(&self, _key: &AudioPlaybackKey) -> AudioPlaybackSnapshot {
                AudioPlaybackSnapshot::default()
            }

            fn invalidate(&self, _key: &AudioResourceKey) {}
            fn release_scope(&self, _scope_id: u64) {}
        }

        struct AudioHostResetGuard;

        impl Drop for AudioHostResetGuard {
            fn drop(&mut self) {
                register_audio_playback_host(None);
            }
        }

        let _lock = crate::block_flow::layout::tests::AUDIO_HOST_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = AudioHostResetGuard;
        register_audio_playback_host(None);

        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .unwrap();

        let cases = [
            (
                "audio_mp3_and_mime",
                "clip.mp3",
                "audio/mpeg",
                "blob-1",
                true,
                true,
            ),
            (
                "audio_ext_only",
                "voice.wav",
                "application/octet-stream",
                "blob-1",
                true,
                true,
            ),
            (
                "audio_mime_only",
                "recording",
                "audio/ogg",
                "blob-1",
                true,
                true,
            ),
            (
                "audio_not_embedded",
                "clip.mp3",
                "audio/mpeg",
                "blob-1",
                false,
                false,
            ),
            (
                "audio_empty_source",
                "clip.mp3",
                "audio/mpeg",
                "",
                true,
                false,
            ),
            (
                "non_audio_pdf",
                "report.pdf",
                "application/pdf",
                "blob-1",
                true,
                false,
            ),
            (
                "non_audio_zip",
                "archive.zip",
                "application/zip",
                "blob-1",
                true,
                false,
            ),
            (
                "non_audio_image",
                "photo.png",
                "image/png",
                "blob-1",
                true,
                false,
            ),
            ("non_audio_empty", "", "", "blob-1", true, false),
        ];

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let titles = BTreeMap::new();
                let images = HashMap::new();
                let snapshot = PageSnapshot {
                    doc_id: "doc:audio-fp".into(),
                    root: None,
                    detached: Vec::new(),
                    surface_ref_registration: Default::default(),
                    lookup: Default::default(),
                };
                let input = FlowInput {
                    typography: None,
                    snapshot: &snapshot,
                    width: 600.0,
                    theme: PlaygroundTheme::Light,
                    page_titles: &titles,
                    images: &images,
                    pdf_previews: None,
                    doc_directory: None,
                    equation_draft: None,
                    env_rev: 1,
                    direction: Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    default_code_line_numbers: None,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                };
                let mut flow = BlockFlow::new();
                for (label, name, mime_type, source_id, embed, expect_change) in cases {
                    let node = make_node(
                        label,
                        "affine:attachment",
                        BlockContent::Attachment {
                            name: name.into(),
                            size: 1024,
                            mime_type: mime_type.into(),
                            source_id: source_id.into(),
                            caption: String::new(),
                            embed,
                        },
                    );

                    register_audio_playback_host(None);
                    let fp_without_host =
                        flow.with_pass(&input, window, None, (0, BTreeSet::new()), None, |p, _| {
                            p.node_fingerprint_hash(&node, 600.0, 0, TextAlign::Left)
                        });

                    register_audio_playback_host(Some(Arc::new(StubAudioPlaybackHost)));
                    let fp_with_host =
                        flow.with_pass(&input, window, None, (0, BTreeSet::new()), None, |p, _| {
                            p.node_fingerprint_hash(&node, 600.0, 0, TextAlign::Left)
                        });

                    register_audio_playback_host(None);
                    let fp_after_clear =
                        flow.with_pass(&input, window, None, (0, BTreeSet::new()), None, |p, _| {
                            p.node_fingerprint_hash(&node, 600.0, 0, TextAlign::Left)
                        });

                    assert_eq!(
                        fp_without_host, fp_after_clear,
                        "{label}: clearing host must restore fingerprint"
                    );
                    if expect_change {
                        assert_ne!(
                            fp_without_host, fp_with_host,
                            "{label}: audio attachment fingerprint must change with audio host"
                        );
                    } else {
                        assert_eq!(
                            fp_without_host, fp_with_host,
                            "{label}: attachment fingerprint must ignore audio host"
                        );
                    }
                }
            })
            .expect("update");
        });
    }

    #[test]
    fn canvas_frame_xywh_changes_attachment_and_embed_linked_doc_fingerprints() {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).expect("fonts");
        });
        let win = app.update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                .expect("window")
        });

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let titles = BTreeMap::from([("target-doc".to_string(), "Target".to_string())]);
                let images = HashMap::new();
                let mut att_plain = make_node(
                    "att-1",
                    "affine:attachment",
                    BlockContent::Attachment {
                        name: "report.pdf".into(),
                        size: 2048,
                        mime_type: "application/pdf".into(),
                        source_id: String::new(),
                        caption: String::new(),
                        embed: false,
                    },
                );
                att_plain
                    .props
                    .insert("prop:style".into(), serde_json::json!("cube"));

                let linked_plain = make_node(
                    "embed-1",
                    "affine:embed-linked-doc",
                    BlockContent::EmbedLinkedDoc {
                        page_id: "target-doc".into(),
                        style: "cube".into(),
                        caption: String::new(),
                    },
                );

                let cases: [(&str, BlockNode, Option<&str>, bool, bool); 6] = [
                    (
                        "attachment_valid_xywh",
                        att_plain.clone(),
                        Some("[0,0,170,170]"),
                        false,
                        true,
                    ),
                    (
                        "attachment_zero_xywh",
                        att_plain.clone(),
                        Some("[0,0,0,170]"),
                        false,
                        false,
                    ),
                    (
                        "attachment_with_typography",
                        att_plain.clone(),
                        Some("[0,0,170,170]"),
                        true,
                        false,
                    ),
                    (
                        "linked_doc_valid_xywh",
                        linked_plain.clone(),
                        Some("[0,0,170,170]"),
                        false,
                        true,
                    ),
                    (
                        "linked_doc_zero_xywh",
                        linked_plain.clone(),
                        Some("[0,0,0,170]"),
                        false,
                        false,
                    ),
                    (
                        "linked_doc_with_typography",
                        linked_plain.clone(),
                        Some("[0,0,170,170]"),
                        true,
                        false,
                    ),
                ];

                let wrap_page = |block: BlockNode| PageSnapshot {
                    doc_id: "doc:canvas-frame-fp".into(),
                    root: Some(BlockNode {
                        id: "root".into(),
                        flavour: "affine:page".into(),
                        version: None,
                        content: BlockContent::Page {
                            title: RichText::default(),
                        },
                        props: BTreeMap::new(),
                        children: vec![BlockNode {
                            id: "note".into(),
                            flavour: "affine:note".into(),
                            version: None,
                            content: BlockContent::Note {
                                display_mode: NoteDisplayMode::Both,
                                xywh: String::new(),
                                background: serde_json::Value::Null,
                                hidden: false,
                            },
                            props: BTreeMap::new(),
                            children: vec![block],
                        }],
                    }),
                    detached: Vec::new(),
                    surface_ref_registration: Default::default(),
                    lookup: Default::default(),
                };

                for (label, base_node, xywh, with_typography, expect_change) in cases {
                    let mut framed_node = base_node.clone();
                    if let Some(raw) = xywh {
                        framed_node
                            .props
                            .insert("prop:xywh".into(), serde_json::json!(raw));
                    }
                    let typography =
                        with_typography.then(crate::block_flow::EditorTypography::default);
                    let snap_base = wrap_page(base_node.clone());
                    let snap_framed = wrap_page(framed_node.clone());
                    let make_input = |snapshot| FlowInput {
                        typography: typography.clone(),
                        snapshot,
                        width: 600.0,
                        theme: PlaygroundTheme::Light,
                        page_titles: &titles,
                        images: &images,
                        pdf_previews: None,
                        doc_directory: None,
                        equation_draft: None,
                        env_rev: 1,
                        direction: Direction::Ltr,
                        locale: ui_i18n::Locale::En,
                        form_factor: FormFactor::Desktop,
                        default_code_line_numbers: None,
                        utc_offset_minutes: 0,
                        utc_offset_at: None,
                    };

                    let mut flow = BlockFlow::new();
                    let fp_base = flow.with_pass(
                        &make_input(&snap_base),
                        window,
                        None,
                        (0, BTreeSet::new()),
                        None,
                        |p, _| p.node_fingerprint_hash(&base_node, 600.0, 0, TextAlign::Left),
                    );
                    let fp_framed = flow.with_pass(
                        &make_input(&snap_framed),
                        window,
                        None,
                        (0, BTreeSet::new()),
                        None,
                        |p, _| p.node_fingerprint_hash(&framed_node, 600.0, 0, TextAlign::Left),
                    );
                    if expect_change {
                        assert_ne!(fp_base, fp_framed, "{label}: fingerprint must change");
                        let mut cached_flow = BlockFlow::new();
                        let first = cached_flow.layout(&make_input(&snap_base), window);
                        let second = cached_flow.layout(&make_input(&snap_framed), window);
                        let cold = BlockFlow::new().layout(&make_input(&snap_framed), window);
                        let id = base_node.id.as_str();
                        assert_ne!(
                            first.block(id).unwrap().body.height,
                            second.block(id).unwrap().body.height,
                            "{label}: cached layout must not reuse stale non-frame body"
                        );
                        assert_eq!(
                            second.block(id).unwrap().body.height,
                            cold.block(id).unwrap().body.height,
                            "{label}: updated layout must match cold pass"
                        );
                    } else {
                        assert_eq!(fp_base, fp_framed, "{label}: fingerprint must stay equal");
                    }
                }
            })
            .expect("update");
        });
    }
}
