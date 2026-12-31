//! Frame title pill and Page Note `EdgelessNoteHeader` preparation helpers.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Deref,
    rc::Rc,
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot};
use ui::{Hsla, Window};

use crate::{
    PlaygroundTheme,
    block_flow::{InlineAlign, InlineBaseline, InlineLayout, InlineStyle, layout_inline},
    theme::FONT_SANS,
};

use super::{
    EdgelessCanvasState, EdgelessRenderInput, FRAME_TITLE_GAP, FRAME_TITLE_HEIGHT,
    LiveGeomOverride, PaintFrame, WorldRect, parse_xywh, prop_bool, resolve_edgeless_color,
};

/// Reference-counted immutable slice supporting `&slice` iteration in `for` loops.
pub(super) struct SharedSlice<T>(Rc<[T]>);

impl<T> Clone for SharedSlice<T> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}
impl<T> Default for SharedSlice<T> {
    fn default() -> Self {
        Self(Rc::from([]))
    }
}
impl<T> From<Vec<T>> for SharedSlice<T> {
    fn from(value: Vec<T>) -> Self {
        Self(Rc::from(value))
    }
}
impl<T> Deref for SharedSlice<T> {
    type Target = [T];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl<'a, T> IntoIterator for &'a SharedSlice<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// Enumerates all present, non-empty child keys in a frame block's `prop:childElementIds`,
/// excluding `node.id` to avoid direct self-cycles.
pub(super) fn frame_child_id_keys(node: &BlockNode) -> impl Iterator<Item = &str> {
    node.props
        .get("prop:childElementIds")
        .and_then(|v| v.as_object())
        .into_iter()
        .flat_map(|m| m.keys().map(String::as_str))
        .filter(|id| !id.is_empty() && *id != node.id)
}

/// Collects present child element ids in a frame block's `prop:childElementIds`.
///
/// Matches Web `0.27.5` `frame-model.ts` semantics where every present key (`true`, `false`,
/// `1`, `null`, etc.) denotes membership, excluding empty keys and direct self-references.
pub fn collect_frame_children(node: &BlockNode) -> Vec<String> {
    frame_child_id_keys(node).map(str::to_string).collect()
}

pub(super) fn for_each_spatial_frame(
    root: &BlockNode,
    mut f: impl FnMut(&BlockNode, &str, WorldRect),
) {
    let mut visit = |node: &BlockNode| {
        if let BlockContent::Frame { title, xywh } = &node.content
            && let Some(rect) = parse_xywh(xywh)
        {
            f(node, title.plain.as_str(), rect);
        }
    };
    for child in &root.children {
        if matches!(child.content, BlockContent::Surface { .. }) {
            for sub in &child.children {
                visit(sub);
            }
        } else {
            visit(child);
        }
    }
}

/// Cache key covering non-width inputs that affect Frame title shaping.
type FrameHeaderBaseKey = (u64, PlaygroundTheme, u64, (u64, usize), u32, [u32; 4]);

/// Cached Frame title layout and child membership reused across pan and zoom frames.
pub(super) struct CachedFrameHeader {
    base_key: FrameHeaderBaseKey,
    screen_w_bits: u32,
    title: String,
    title_inline: Rc<InlineLayout>,
    pill_screen_w: f32,
    untruncated: bool,
    untruncated_width: f32,
    frame_children: Rc<[String]>,
}

impl CachedFrameHeader {
    pub(super) fn advance_doc_rev(&mut self, from_rev: u64, to_rev: u64) {
        if self.base_key.0 == from_rev {
            self.base_key.0 = to_rev;
        }
    }
}

fn shape_frame_title(
    title_plain: &str,
    title_color: Hsla,
    max_screen_w: f32,
    inner_title_w: f32,
    window: &Window,
) -> (Rc<InlineLayout>, f32, bool, f32) {
    let title_style = InlineStyle::new(FONT_SANS, 14.0, 500.0, title_color);
    let truncated =
        crate::block_flow::truncate_to_width(window, title_plain, &title_style, inner_title_w);
    let untruncated = truncated.text.as_ref() == title_plain;
    let untruncated_width = f32::from(truncated.width());
    let title_inline = Rc::new(layout_inline(
        &truncated.text,
        &title_style,
        max_screen_w,
        FRAME_TITLE_HEIGHT,
        InlineBaseline::Of(&title_style),
        InlineAlign::Left,
        window,
    ));
    let pill_screen_w = (title_inline.content_width() + 8.0)
        .min(max_screen_w)
        .max(28.0);
    (title_inline, pill_screen_w, untruncated, untruncated_width)
}

/// Whether a Frame's title pill is hidden (empty title or zoomed out past `22 / zoom >= rect.h`).
pub(super) fn is_frame_title_hidden(title_plain: &str, rect_h: f32, inv_zoom: f32) -> bool {
    title_plain.is_empty() || FRAME_TITLE_HEIGHT * inv_zoom >= rect_h
}

/// Rebuild cached `PaintFrame`s after live drag/resize overrides, recomputing title pills and
/// nested-frame title offsets.
pub(super) fn rebuild_frames_for_overrides(
    cached_frames: &[PaintFrame],
    live_overrides: &BTreeMap<String, LiveGeomOverride>,
    zoom: f32,
) -> Vec<PaintFrame> {
    let inv_z = 1.0 / zoom.max(0.1);
    let gap = FRAME_TITLE_GAP * inv_z;
    let mut frames: Vec<_> = cached_frames
        .iter()
        .map(|f| {
            let rect = live_overrides.get(&f.id).map_or(f.rect, |ov| ov.rect);
            let (pw, ph) = (
                f.title_pill_screen_size.0 * inv_z,
                f.title_pill_screen_size.1 * inv_z,
            );
            PaintFrame {
                id: f.id.clone(),
                title: f.title.clone(),
                title_hidden: is_frame_title_hidden(&f.title, rect.h, inv_z),
                index: f.index.clone(),
                frame_children: Rc::clone(&f.frame_children),
                rect,
                title_inline: Rc::clone(&f.title_inline),
                title_pill_rect: WorldRect::new(rect.x, rect.y - ph - gap, pw, ph),
                title_pill_screen_size: f.title_pill_screen_size,
                title_pill_bg: f.title_pill_bg,
                title_color: f.title_color,
                fill: f.fill,
                locked: f.locked,
            }
        })
        .collect();
    apply_nested_frame_title_offsets(&mut frames, zoom);
    frames
}

/// Prepare a `PaintFrame` with cached title shaping, luminance-contrasted text,
/// and hidden empty-title semantics.
pub(super) fn prepare_paint_frame(
    frame_headers: &mut HashMap<String, CachedFrameHeader>,
    child: &BlockNode,
    title_plain: &str,
    rect: WorldRect,
    zoom: f32,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
) -> PaintFrame {
    let fill = child
        .props
        .get("prop:background")
        .and_then(|v| resolve_edgeless_color(v, input.theme))
        .filter(|c| !c.is_transparent());
    let inv_zoom = 1.0 / zoom.max(0.1);
    let title_hidden = is_frame_title_hidden(title_plain, rect.h, inv_zoom);
    let default_pill_bg = if input.theme.mode() == ui_tokens::ThemeMode::Dark {
        input.palette.panel
    } else {
        input
            .theme
            .css_var("--affine-v2-edgeless-frame-background-white")
            .unwrap_or(input.palette.panel)
    };
    let title_pill_bg = fill.unwrap_or(default_pill_bg);
    let title_color = if fill.is_some() {
        if title_pill_bg.l > 0.55 {
            ui::hsla(0.0, 0.0, 0.12, 1.0)
        } else {
            Hsla::white()
        }
    } else if input.theme.mode() == ui_tokens::ThemeMode::Dark {
        input.theme.palette().text_primary
    } else {
        input
            .theme
            .css_var("--affine-v2-edgeless-frame-fontColor-font")
            .unwrap_or(input.theme.palette().text_primary)
    };
    let screen_w = rect.w * zoom;
    let screen_w_bits = screen_w.to_bits();
    let max_screen_w = screen_w.max(80.0);
    let inner_title_w = (max_screen_w - 8.0).max(20.0);
    let base_key: FrameHeaderBaseKey = (
        input.doc_rev,
        input.theme,
        input.env_rev,
        window.text_system().font_cache_key(),
        window.scale_factor().to_bits(),
        [
            title_color.h.to_bits(),
            title_color.s.to_bits(),
            title_color.l.to_bits(),
            title_color.a.to_bits(),
        ],
    );
    let (title_inline, pill_screen_w, frame_children) =
        if let Some(entry) = frame_headers.get_mut(&child.id) {
            if !entry
                .frame_children
                .iter()
                .map(String::as_str)
                .eq(frame_child_id_keys(child))
            {
                entry.frame_children = Rc::from(collect_frame_children(child));
            }
            let same_base = entry.base_key == base_key && entry.title == title_plain;
            let exact_hit = same_base && entry.screen_w_bits == screen_w_bits;
            let untruncated_hit = same_base
                && entry.untruncated
                && entry.untruncated_width <= inner_title_w
                && entry.title_inline.line_count == 1
                && entry.title_inline.content_width() <= max_screen_w;
            if exact_hit {
                (
                    Rc::clone(&entry.title_inline),
                    entry.pill_screen_w,
                    Rc::clone(&entry.frame_children),
                )
            } else if untruncated_hit {
                let pill_w = (entry.title_inline.content_width() + 8.0)
                    .min(max_screen_w)
                    .max(28.0);
                entry.screen_w_bits = screen_w_bits;
                entry.pill_screen_w = pill_w;
                (
                    Rc::clone(&entry.title_inline),
                    pill_w,
                    Rc::clone(&entry.frame_children),
                )
            } else {
                let (inline, pill_w, untruncated, untruncated_width) = shape_frame_title(
                    title_plain,
                    title_color,
                    max_screen_w,
                    inner_title_w,
                    window,
                );
                entry.base_key = base_key;
                entry.screen_w_bits = screen_w_bits;
                entry.title.clear();
                entry.title.push_str(title_plain);
                entry.title_inline = Rc::clone(&inline);
                entry.pill_screen_w = pill_w;
                entry.untruncated = untruncated;
                entry.untruncated_width = untruncated_width;
                (inline, pill_w, Rc::clone(&entry.frame_children))
            }
        } else {
            let (title_inline, pill_screen_w, untruncated, untruncated_width) = shape_frame_title(
                title_plain,
                title_color,
                max_screen_w,
                inner_title_w,
                window,
            );
            let frame_children: Rc<[String]> = Rc::from(collect_frame_children(child));
            frame_headers.insert(
                child.id.clone(),
                CachedFrameHeader {
                    base_key,
                    screen_w_bits,
                    title: title_plain.to_string(),
                    title_inline: Rc::clone(&title_inline),
                    pill_screen_w,
                    untruncated,
                    untruncated_width,
                    frame_children: Rc::clone(&frame_children),
                },
            );
            (title_inline, pill_screen_w, frame_children)
        };
    let pill_screen_h = FRAME_TITLE_HEIGHT;
    let pill_world_w = pill_screen_w * inv_zoom;
    let pill_world_h = pill_screen_h * inv_zoom;
    let pill_world_gap = FRAME_TITLE_GAP * inv_zoom;
    let title_pill_rect = WorldRect::new(
        rect.x,
        rect.y - pill_world_h - pill_world_gap,
        pill_world_w,
        pill_world_h,
    );
    let index = child
        .props
        .get("prop:index")
        .and_then(|v| v.as_str())
        .unwrap_or("a0")
        .to_string();
    let locked = prop_bool(child, "prop:lockedBySelf", false);
    PaintFrame {
        id: child.id.clone(),
        title: title_plain.to_string(),
        title_hidden,
        index,
        frame_children,
        rect,
        title_inline,
        title_pill_rect,
        title_pill_screen_size: (pill_screen_w, pill_screen_h),
        title_pill_bg,
        title_color,
        fill,
        locked,
    }
}

/// Move nested Frame title pills inside their top-left corner so they never collide with
/// the enclosing parent Frame.
pub(super) fn apply_nested_frame_title_offsets(frames: &mut [PaintFrame], zoom: f32) {
    if frames.len() < 2 {
        return;
    }
    let inv_zoom = 1.0 / zoom.max(0.1);
    for i in 0..frames.len() {
        let rect = frames[i].rect;
        let (cx, cy) = rect.center();
        let area = rect.w * rect.h;
        let id = frames[i].id.as_str();
        let is_nested = frames.iter().enumerate().any(|(j, other)| {
            j != i
                && other.id != id
                && (other.frame_children.iter().any(|cid| cid == id)
                    || (cx > other.rect.x
                        && cx < other.rect.right()
                        && cy > other.rect.y
                        && cy < other.rect.bottom()
                        && other.rect.w * other.rect.h > area))
        });
        if is_nested {
            frames[i].title_pill_rect.x = rect.x + FRAME_TITLE_GAP * inv_zoom;
            frames[i].title_pill_rect.y = rect.y + FRAME_TITLE_GAP * inv_zoom;
        }
    }
}

/// Cache key covering every input that affects `prepare_note_order_badge` output.
pub(super) type NoteOrderBadgeKey = (usize, u64, (u64, usize), [u32; 4], u32);

fn note_order_badge_key(
    order_num: usize,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
) -> NoteOrderBadgeKey {
    let brand = input.palette.brand;
    (
        order_num,
        input.env_rev,
        window.text_system().font_cache_key(),
        [
            brand.h.to_bits(),
            brand.s.to_bits(),
            brand.l.to_bits(),
            brand.a.to_bits(),
        ],
        window.scale_factor().to_bits(),
    )
}

/// Prepare or reuse the cached 1-based Page reading-order badge inline layout for a selected Page Note.
pub(super) fn prepare_cached_note_order_badge(
    cached: Option<&mut super::CachedNoteFlow>,
    order_num: usize,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
) -> Rc<InlineLayout> {
    let key = note_order_badge_key(order_num, input, window);
    if let Some(entry) = cached {
        if let Some((cached_key, layout)) = &entry.order_badge
            && *cached_key == key
        {
            return Rc::clone(layout);
        }
        let layout = prepare_note_order_badge(order_num, input, window);
        entry.order_badge = Some((key, Rc::clone(&layout)));
        layout
    } else {
        prepare_note_order_badge(order_num, input, window)
    }
}

/// Prepare the compact 1-based Page reading-order badge inline layout for a selected Page Note.
pub(super) fn prepare_note_order_badge(
    order_num: usize,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
) -> Rc<InlineLayout> {
    let order_label = order_num.to_string();
    let badge_style = InlineStyle::new(FONT_SANS, 11.0, 600.0, input.palette.brand);
    Rc::new(layout_inline(
        &order_label,
        &badge_style,
        18.0,
        18.0,
        InlineBaseline::Of(&badge_style),
        InlineAlign::Center,
        window,
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct CachedSpatialSceneKey {
    pub(super) doc_rev: u64,
    pub(super) snapshot_root_sig: u64,
    pub(super) theme: PlaygroundTheme,
    pub(super) palette_sig: u64,
    pub(super) env_rev: u64,
    pub(super) preview_rev: u64,
    pub(super) members_rev: u64,
    pub(super) preedit_nonce: u64,
    pub(super) direction: ui::Direction,
    pub(super) locale: ui_i18n::Locale,
    pub(super) form_factor: crate::block_flow::FormFactor,
    pub(super) utc_offset_minutes: i32,
    pub(super) local_collapsed_sig: u64,
    pub(super) default_code_line_numbers: Option<bool>,
    pub(super) selection_len: usize,
    pub(super) selection_sig: u64,
    pub(super) note_database_rev_sig: u64,
    pub(super) surface_cards_rev: u64,
    pub(super) surface_cards_readonly: bool,
    pub(super) enable_advanced_block_visibility: bool,
    pub(super) font_cache_key: (u64, usize),
    pub(super) scale_factor_bits: u32,
    pub(super) zoom_bits: u32,
}

impl CachedSpatialSceneKey {
    pub(super) fn same_except_zoom(&self, other: &Self) -> bool {
        Self {
            zoom_bits: other.zoom_bits,
            ..*self
        } == *other
    }
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

#[inline]
fn hash_u64(h: &mut u64, v: u64) {
    *h = (*h ^ v).wrapping_mul(FNV_PRIME);
}

#[inline]
fn hash_bytes(h: &mut u64, bytes: &[u8]) {
    hash_u64(h, bytes.len() as u64);
    for &b in bytes {
        hash_u64(h, u64::from(b));
    }
}

fn hash_hsla(h: &mut u64, c: Hsla) {
    for bits in [c.h.to_bits(), c.s.to_bits(), c.l.to_bits(), c.a.to_bits()] {
        hash_u64(h, u64::from(bits));
    }
}

pub(super) fn hash_id_set(set: &BTreeSet<String>) -> u64 {
    let mut h = FNV_OFFSET;
    hash_u64(&mut h, set.len() as u64);
    for id in set {
        hash_bytes(&mut h, id.as_bytes());
    }
    h
}

fn hash_block_sig(h: &mut u64, node: &BlockNode) {
    hash_bytes(h, node.id.as_bytes());
    hash_bytes(h, node.flavour.as_bytes());
    hash_u64(h, node.children.len() as u64);
    hash_u64(h, node.props.len() as u64);
    if let Some(idx) = node.props.get("prop:index").and_then(|v| v.as_str()) {
        hash_bytes(h, idx.as_bytes());
    }
    hash_u64(h, u64::from(prop_bool(node, "prop:lockedBySelf", false)));
    match &node.content {
        BlockContent::Frame { title, xywh } => {
            hash_u64(h, 1);
            hash_bytes(h, title.plain.as_bytes());
            hash_bytes(h, xywh.as_bytes());
            let n = node
                .props
                .get("prop:childElementIds")
                .and_then(|v| v.as_object())
                .map_or(0, serde_json::Map::len);
            hash_u64(h, n as u64);
        }
        BlockContent::Note {
            display_mode,
            xywh,
            hidden,
            ..
        } => {
            hash_u64(h, 2);
            hash_u64(h, *display_mode as u64);
            hash_bytes(h, xywh.as_bytes());
            hash_u64(h, u64::from(*hidden));
            hash_u64(h, node.children.as_ptr() as usize as u64);
        }
        BlockContent::EdgelessText { xywh } => {
            hash_u64(h, 3);
            hash_bytes(h, xywh.as_bytes());
            hash_u64(h, node.children.as_ptr() as usize as u64);
        }
        BlockContent::Surface {
            element_count,
            elements,
        } => {
            hash_u64(h, 4);
            hash_u64(h, *element_count as u64);
            hash_u64(h, elements.len() as u64);
            hash_u64(h, elements.as_ptr() as usize as u64);
            for el in elements {
                hash_bytes(h, el.id.as_bytes());
                hash_bytes(h, el.index.as_bytes());
                hash_u64(
                    h,
                    u64::from(el.hidden) | (u64::from(el.locked_by_self) << 1),
                );
                hash_u64(h, el.rotate.to_bits());
            }
            for sub in &node.children {
                hash_block_sig(h, sub);
            }
        }
        _ => {
            hash_u64(h, 5);
            if let Some(xywh) = node.props.get("prop:xywh").and_then(|v| v.as_str()) {
                hash_bytes(h, xywh.as_bytes());
            }
            if let Some(scale) = node.props.get("prop:scale").and_then(|v| v.as_f64()) {
                hash_u64(h, scale.to_bits());
            }
            if matches!(node.content, BlockContent::Unknown(_)) {
                for (k, v) in &node.props {
                    if !k.starts_with("sys:") {
                        hash_bytes(h, k.as_bytes());
                        hash_bytes(h, v.to_string().as_bytes());
                    }
                }
            }
        }
    }
}

fn snapshot_root_sig(snapshot: &PageSnapshot) -> u64 {
    let mut h = FNV_OFFSET;
    hash_bytes(&mut h, snapshot.doc_id.as_bytes());
    hash_u64(&mut h, snapshot.detached.len() as u64);
    if let Some(root) = &snapshot.root {
        hash_u64(&mut h, 1);
        hash_bytes(&mut h, root.id.as_bytes());
        hash_u64(&mut h, root.children.len() as u64);
        for child in &root.children {
            hash_block_sig(&mut h, child);
        }
    } else {
        hash_u64(&mut h, 0);
    }
    h
}

pub(super) fn build_scene_key(
    state: &EdgelessCanvasState,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
    zoom: f32,
    selection_sig: u64,
) -> CachedSpatialSceneKey {
    let mut palette_sig = FNV_OFFSET;
    for c in [
        input.palette.brand,
        input.palette.background,
        input.palette.border,
        input.palette.panel,
    ] {
        hash_hsla(&mut palette_sig, c);
    }
    let local_collapsed_sig = input.local_collapsed.map_or(0, |set| {
        let mut h = hash_id_set(set);
        hash_u64(&mut h, 1);
        h
    });
    let note_database_rev_sig = state.note_database_rev.as_ref().map_or(0, |(id, rev)| {
        let mut h = FNV_OFFSET;
        hash_bytes(&mut h, id.as_bytes());
        hash_u64(&mut h, *rev);
        h
    });
    CachedSpatialSceneKey {
        doc_rev: input.doc_rev,
        snapshot_root_sig: snapshot_root_sig(input.snapshot),
        theme: input.theme,
        palette_sig,
        env_rev: input.env_rev,
        preview_rev: input.preview_rev,
        members_rev: input.doc_directory.map_or(0, |d| d.members_revision()),
        preedit_nonce: input.preedit_nonce,
        direction: input.direction,
        locale: input.locale,
        form_factor: input.form_factor,
        utc_offset_minutes: input.utc_offset_minutes,
        local_collapsed_sig,
        default_code_line_numbers: input.default_code_line_numbers,
        selection_len: state.authoring.selection.len(),
        selection_sig,
        note_database_rev_sig,
        surface_cards_rev: state.surface_cards.combined_revision(),
        surface_cards_readonly: state.surface_cards_readonly,
        enable_advanced_block_visibility: state.enable_advanced_block_visibility,
        font_cache_key: window.text_system().font_cache_key(),
        scale_factor_bits: window.scale_factor().to_bits(),
        zoom_bits: zoom.to_bits(),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        borrow::Cow,
        collections::{BTreeMap, BTreeSet, HashMap},
        rc::Rc,
    };

    use blocksuite_playground_doc::{
        read::{BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText},
        schema::ParagraphType,
    };
    use serde_json::Value as JsonValue;
    use ui::{AppContext as _, Application, HeadlessPlatform, IntoElement, Window, div};

    use crate::{FormFactor, PlaygroundTheme, edgeless::prepare_edgeless_scene};

    use super::super::{EdgelessCanvasState, EdgelessRenderInput};

    struct EmptyView;

    impl ui::Render for EmptyView {
        fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            div()
        }
    }

    fn note_node(id: &str, idx: usize, display_mode: NoteDisplayMode) -> BlockNode {
        let col = (idx % 25) as f32;
        let row = (idx / 25) as f32;
        BlockNode {
            id: id.into(),
            flavour: "affine:note".into(),
            version: Some(1),
            props: BTreeMap::from([("prop:index".into(), JsonValue::String(format!("a{idx:03}")))]),
            content: BlockContent::Note {
                display_mode,
                xywh: format!("[{},{},300,140]", col * 340.0, row * 180.0),
                background: JsonValue::Null,
                hidden: false,
            },
            children: vec![BlockNode {
                id: format!("{id}-p"),
                flavour: "affine:paragraph".into(),
                version: Some(2),
                props: BTreeMap::new(),
                content: BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: RichText::default(),
                    collapsed: false,
                    text_align: None,
                },
                children: Vec::new(),
            }],
        }
    }

    fn notes_snapshot(notes: Vec<BlockNode>) -> PageSnapshot {
        PageSnapshot {
            doc_id: "doc:notes-badge".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "page".into(),
                flavour: "affine:page".into(),
                version: Some(2),
                props: BTreeMap::new(),
                content: BlockContent::Page {
                    title: RichText::default(),
                },
                children: notes,
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        }
    }

    fn render_scene(
        state: &mut EdgelessCanvasState,
        snapshot: &PageSnapshot,
        doc_rev: u64,
        env_rev: u64,
        theme: PlaygroundTheme,
        window: &Window,
    ) -> super::super::PreparedEdgelessScene {
        render_scene_with_brand(state, snapshot, doc_rev, env_rev, theme, None, window)
    }

    fn render_scene_with_brand(
        state: &mut EdgelessCanvasState,
        snapshot: &PageSnapshot,
        doc_rev: u64,
        env_rev: u64,
        theme: PlaygroundTheme,
        brand_override: Option<ui::Hsla>,
        window: &Window,
    ) -> super::super::PreparedEdgelessScene {
        let mut palette = theme.palette();
        if let Some(brand) = brand_override {
            palette.brand = brand;
        }
        let page_titles = BTreeMap::new();
        let images = HashMap::new();
        let input = EdgelessRenderInput {
            snapshot,
            doc_rev,
            env_rev,
            preview_rev: 0,
            preedit_nonce: 0,
            theme,
            palette: &palette,
            page_titles: &page_titles,
            images: &images,
            pdf_previews: None,
            audio_paints: None,
            doc_directory: None,
            viewport_width: 1280.0,
            viewport_height: 800.0,
            direction: ui::Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: FormFactor::Desktop,
            utc_offset_minutes: 0,
            utc_offset_at: None,
            editing_selection: None,
            local_collapsed: None,
            default_code_line_numbers: None,
        };
        prepare_edgeless_scene(state, &input, window)
    }

    #[test]
    fn selected_note_order_badges_reuse_across_zoom_and_reclaim_on_delete() {
        let notes: Vec<BlockNode> = (0..250)
            .map(|i| note_node(&format!("n-{i:03}"), i, NoteDisplayMode::Both))
            .collect();
        let full_snap = notes_snapshot(notes.clone());
        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let mut state = EdgelessCanvasState::new();
                state.enable_advanced_block_visibility = true;
                state.authoring.selection = (0..250)
                    .map(|i| format!("n-{i:03}"))
                    .collect::<BTreeSet<_>>();

                state.camera.zoom = 1.0;
                let frame1 =
                    render_scene(&mut state, &full_snap, 1, 1, PlaygroundTheme::Light, window);
                assert_eq!(frame1.notes.len(), 250);
                let baseline_badges: Vec<_> = frame1
                    .notes
                    .iter()
                    .map(|n| {
                        n.page_order_badge
                            .as_ref()
                            .expect("selected note badge")
                            .clone()
                    })
                    .collect();

                for zoom in [0.25_f32, 0.5, 1.5, 2.0, 4.0] {
                    state.camera.zoom = zoom;
                    let frame =
                        render_scene(&mut state, &full_snap, 1, 1, PlaygroundTheme::Light, window);
                    assert_eq!(state.last_frame_relayouts, 0);
                    assert_eq!(frame.notes.len(), 250);
                    for (idx, (note, expected)) in
                        frame.notes.iter().zip(baseline_badges.iter()).enumerate()
                    {
                        let actual = note.page_order_badge.as_ref().expect("selected note badge");
                        assert!(
                            Rc::ptr_eq(actual, expected),
                            "zoom {zoom}: note {idx} badge was reallocated"
                        );
                    }
                }

                let weak_deleted: Vec<_> =
                    baseline_badges[100..].iter().map(Rc::downgrade).collect();
                drop(baseline_badges);
                drop(frame1);

                let shrunk_snap = notes_snapshot(notes[..100].to_vec());
                state.authoring.selection = (0..100)
                    .map(|i| format!("n-{i:03}"))
                    .collect::<BTreeSet<_>>();
                let frame_after_delete = render_scene(
                    &mut state,
                    &shrunk_snap,
                    2,
                    1,
                    PlaygroundTheme::Light,
                    window,
                );
                assert_eq!(state.note_flows.len(), 100);
                assert_eq!(frame_after_delete.notes.len(), 100);
                drop(frame_after_delete);
                for (offset, weak) in weak_deleted.iter().enumerate() {
                    assert_eq!(
                        weak.strong_count(),
                        0,
                        "deleted note {} kept cached order badge alive",
                        offset + 100
                    );
                }
                cx.new(|_| EmptyView)
            })
            .unwrap();
        });
    }

    #[test]
    fn deselecting_notes_releases_cached_order_badges() {
        let notes: Vec<_> = (0..250)
            .map(|i| note_node(&format!("n-{i:03}"), i, NoteDisplayMode::Both))
            .collect();
        let mut state = EdgelessCanvasState::new();
        state.enable_advanced_block_visibility = true;
        state.authoring.selection = notes.iter().map(|note| note.id.clone()).collect();
        let snapshot = notes_snapshot(notes);
        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let selected =
                    render_scene(&mut state, &snapshot, 1, 1, PlaygroundTheme::Light, window);
                let badges: Vec<_> = selected
                    .notes
                    .iter()
                    .map(|note| Rc::downgrade(note.page_order_badge.as_ref().unwrap()))
                    .collect();
                assert_eq!(badges.len(), 250);
                drop(selected);
                assert!(badges.iter().all(|badge| badge.strong_count() >= 1));

                state.authoring.selection.clear();
                let deselected =
                    render_scene(&mut state, &snapshot, 1, 1, PlaygroundTheme::Light, window);
                assert_eq!(deselected.notes.len(), 250);
                assert!(
                    deselected
                        .notes
                        .iter()
                        .all(|note| note.page_order_badge.is_none())
                );
                assert!(badges.iter().all(|badge| badge.strong_count() == 0));
                cx.new(|_| EmptyView)
            })
            .unwrap();
        });
    }

    #[cfg(target_os = "linux")]
    fn inter_without_digits() -> Vec<u8> {
        use ttf_parser::{Face, Tag};

        let original = ui_tokens::INTER_VARIABLE_TTF;
        let face = Face::parse(original, 0).unwrap();
        let cmap = face.raw_face().table(Tag::from_bytes(b"cmap")).unwrap();
        let offset = cmap.as_ptr().addr() - original.as_ptr().addr();
        let mut font = original.to_vec();

        // Replace the character map with one Unicode format 12 subtable.
        // Keep the glyphs that the font system uses for text metrics.
        let metrics_chars = [' ', 'A', 'g', 'm'];
        let mut table = Vec::new();
        for field in [0u16, 1, 3, 10] {
            table.extend(field.to_be_bytes());
        }
        table.extend(12u32.to_be_bytes());
        table.extend(12u16.to_be_bytes());
        table.extend(0u16.to_be_bytes());
        table.extend((16 + 12 * metrics_chars.len() as u32).to_be_bytes());
        table.extend(0u32.to_be_bytes());
        table.extend((metrics_chars.len() as u32).to_be_bytes());
        for ch in metrics_chars {
            let code = ch as u32;
            let glyph = face.glyph_index(ch).unwrap();
            for field in [code, code, u32::from(glyph.0)] {
                table.extend(field.to_be_bytes());
            }
        }
        font[offset..offset + table.len()].copy_from_slice(&table);
        font
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn selected_note_order_badge_reshapes_when_a_fallback_adds_digits() {
        let snapshot = notes_snapshot(vec![note_node("n-0", 0, NoteDisplayMode::Both)]);
        let app =
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|cx| {
                cx.text_system()
                    .add_fonts(vec![Cow::Owned(inter_without_digits())])
                    .unwrap();
            });
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let mut font = ui::font(super::FONT_SANS);
                font.weight = ui::FontWeight(600.0);
                font.fallbacks = Some(crate::default_font_fallbacks());
                let text_system = window.text_system();
                let primary = text_system.resolve_font(&font);
                let generation = text_system.font_generation();
                assert!(text_system.advance(primary, ui::px(11.0), '1').is_err());

                let badge = |state: &mut EdgelessCanvasState| {
                    state.enable_advanced_block_visibility = true;
                    state.authoring.selection.insert("n-0".into());
                    render_scene(state, &snapshot, 1, 1, PlaygroundTheme::Light, window)
                        .notes
                        .last()
                        .unwrap()
                        .page_order_badge
                        .as_ref()
                        .unwrap()
                        .clone()
                };
                let mut state = EdgelessCanvasState::new();
                let before = badge(&mut state);
                cx.text_system()
                    .add_fonts(vec![Cow::Borrowed(ui_tokens::IBM_PLEX_MONO_REGULAR_TTF)])
                    .unwrap();

                assert_eq!(text_system.resolve_font(&font), primary);
                assert_eq!(text_system.font_generation(), generation + 1);
                let updated = badge(&mut state);
                let fresh = badge(&mut EdgelessCanvasState::new());
                assert_ne!(before.content_width(), fresh.content_width());
                assert!(!Rc::ptr_eq(&before, &updated));
                assert_eq!(updated.content_width(), fresh.content_width());
                cx.new(|_| EmptyView)
            })
            .unwrap();
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn selected_note_order_badge_reuses_within_and_reshapes_across_text_systems() {
        let snapshot = notes_snapshot(vec![note_node("n-0", 0, NoteDisplayMode::Both)]);
        let app_with_font = |font: &'static [u8]| {
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|cx| {
                cx.text_system()
                    .add_fonts(vec![Cow::Borrowed(font)])
                    .unwrap();
            })
        };
        let app_inter = app_with_font(ui_tokens::INTER_VARIABLE_TTF);
        let app_mono = app_with_font(ui_tokens::IBM_PLEX_MONO_REGULAR_TTF);
        let badge = |app: &ui::ApplicationHandle, state: &mut EdgelessCanvasState| {
            app.update(|cx| {
                let handle = cx
                    .open_window(ui::WindowOptions::default(), |_, cx| cx.new(|_| EmptyView))
                    .unwrap();
                handle
                    .update(cx, |_, window, _| {
                        assert_eq!(window.scale_factor(), 1.0);
                        assert_eq!(window.text_system().font_generation(), 1);
                        state.enable_advanced_block_visibility = true;
                        state.authoring.selection.insert("n-0".into());
                        render_scene(state, &snapshot, 1, 1, PlaygroundTheme::Light, window)
                            .notes
                            .last()
                            .unwrap()
                            .page_order_badge
                            .as_ref()
                            .unwrap()
                            .clone()
                    })
                    .unwrap()
            })
        };

        let mut shared = EdgelessCanvasState::new();
        let inter = badge(&app_inter, &mut shared);
        assert!(Rc::ptr_eq(&inter, &badge(&app_inter, &mut shared)));

        let mono = badge(&app_mono, &mut shared);
        let fresh_mono = badge(&app_mono, &mut EdgelessCanvasState::new());
        assert_ne!(inter.content_width(), fresh_mono.content_width());
        assert!(!Rc::ptr_eq(&inter, &mono));
        assert_eq!(mono.content_width(), fresh_mono.content_width());

        let restored = badge(&app_inter, &mut shared);
        assert!(!Rc::ptr_eq(&mono, &restored));
        assert_eq!(restored.content_width(), inter.content_width());
    }

    #[test]
    fn selected_note_order_badges_invalidate_on_order_theme_env_dpr_and_font_changes() {
        let base_notes = vec![
            note_node("n-0", 0, NoteDisplayMode::Both),
            note_node("n-1", 1, NoteDisplayMode::Both),
            note_node("n-2", 2, NoteDisplayMode::Both),
        ];
        let base_snap = notes_snapshot(base_notes.clone());
        let edgeless_only_first = notes_snapshot(vec![
            note_node("n-0", 0, NoteDisplayMode::EdgelessOnly),
            base_notes[1].clone(),
            base_notes[2].clone(),
        ]);
        let swapped_snap = notes_snapshot(vec![
            base_notes[1].clone(),
            base_notes[0].clone(),
            base_notes[2].clone(),
        ]);

        let app =
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|cx| {
                // Register only IBM Plex Mono first so FONT_SANS ("Inter") falls back,
                // then register Inter later to verify dynamic font invalidation.
                cx.text_system()
                    .add_fonts(vec![Cow::Borrowed(ui_tokens::bundled_font_bytes()[1])])
                    .unwrap();
            });

        let mut shared_state = EdgelessCanvasState::new();
        shared_state.enable_advanced_block_visibility = true;
        shared_state.authoring.selection = ["n-0", "n-1", "n-2"]
            .into_iter()
            .map(str::to_string)
            .collect();

        let (b0_init, b1_init, b2_init) = app.update(|cx| {
            let res = cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let f0 = render_scene(
                    &mut shared_state,
                    &base_snap,
                    1,
                    1,
                    PlaygroundTheme::Light,
                    window,
                );
                let b0 = f0.notes[0].page_order_badge.as_ref().unwrap().clone();
                let b1 = f0.notes[1].page_order_badge.as_ref().unwrap().clone();
                let b2 = f0.notes[2].page_order_badge.as_ref().unwrap().clone();

                // 1. Display mode change on n-0 shifts n-1 and n-2 reading orders (2,3 -> 1,2).
                let f_mode = render_scene(
                    &mut shared_state,
                    &edgeless_only_first,
                    2,
                    1,
                    PlaygroundTheme::Light,
                    window,
                );
                assert!(f_mode.notes[0].page_order_badge.is_none());
                assert!(!Rc::ptr_eq(
                    f_mode.notes[1].page_order_badge.as_ref().unwrap(),
                    &b1
                ));
                assert!(!Rc::ptr_eq(
                    f_mode.notes[2].page_order_badge.as_ref().unwrap(),
                    &b2
                ));

                // 2. Restore base, then swap sys:children order of n-0 and n-1: n-2 keeps order 3, n-0/n-1 swap.
                let f_restored = render_scene(
                    &mut shared_state,
                    &base_snap,
                    3,
                    1,
                    PlaygroundTheme::Light,
                    window,
                );
                let b0_r = f_restored.notes[0]
                    .page_order_badge
                    .as_ref()
                    .unwrap()
                    .clone();
                assert!(Rc::ptr_eq(&b0_r, &b0));
                let b1_r = f_restored.notes[1]
                    .page_order_badge
                    .as_ref()
                    .unwrap()
                    .clone();
                let b2_r = f_restored.notes[2]
                    .page_order_badge
                    .as_ref()
                    .unwrap()
                    .clone();

                let f_swap = render_scene(
                    &mut shared_state,
                    &swapped_snap,
                    4,
                    1,
                    PlaygroundTheme::Light,
                    window,
                );
                assert!(!Rc::ptr_eq(
                    f_swap.notes[0].page_order_badge.as_ref().unwrap(),
                    &b1_r
                ));
                assert!(!Rc::ptr_eq(
                    f_swap.notes[1].page_order_badge.as_ref().unwrap(),
                    &b0_r
                ));
                assert!(Rc::ptr_eq(
                    f_swap.notes[2].page_order_badge.as_ref().unwrap(),
                    &b2_r
                ));

                // 3. Brand palette change invalidates badge (matching brand reuses).
                let f_light = render_scene(
                    &mut shared_state,
                    &base_snap,
                    5,
                    1,
                    PlaygroundTheme::Light,
                    window,
                );
                let light_b0 = f_light.notes[0].page_order_badge.as_ref().unwrap().clone();
                let f_dark = render_scene(
                    &mut shared_state,
                    &base_snap,
                    5,
                    1,
                    PlaygroundTheme::Dark,
                    window,
                );
                if PlaygroundTheme::Light.palette().brand == PlaygroundTheme::Dark.palette().brand {
                    assert!(Rc::ptr_eq(
                        f_dark.notes[0].page_order_badge.as_ref().unwrap(),
                        &light_b0
                    ));
                }
                let f_custom_brand = render_scene_with_brand(
                    &mut shared_state,
                    &base_snap,
                    5,
                    1,
                    PlaygroundTheme::Dark,
                    Some(ui::hsla(0.05, 0.85, 0.55, 1.0)),
                    window,
                );
                assert!(!Rc::ptr_eq(
                    f_custom_brand.notes[0].page_order_badge.as_ref().unwrap(),
                    &light_b0
                ));
                let f_dark_reset = render_scene(
                    &mut shared_state,
                    &base_snap,
                    5,
                    1,
                    PlaygroundTheme::Dark,
                    window,
                );

                // 4. env_rev increment invalidates badge.
                let dark_b0 = f_dark_reset.notes[0]
                    .page_order_badge
                    .as_ref()
                    .unwrap()
                    .clone();
                let f_env = render_scene(
                    &mut shared_state,
                    &base_snap,
                    5,
                    2,
                    PlaygroundTheme::Dark,
                    window,
                );
                assert!(!Rc::ptr_eq(
                    f_env.notes[0].page_order_badge.as_ref().unwrap(),
                    &dark_b0
                ));

                // 5. Dynamic font registration without bumping env_rev invalidates badge.
                let pre_font_b0 = f_env.notes[0].page_order_badge.as_ref().unwrap().clone();
                cx.text_system()
                    .add_fonts(vec![Cow::Borrowed(ui_tokens::bundled_font_bytes()[0])])
                    .unwrap();
                let f_font = render_scene(
                    &mut shared_state,
                    &base_snap,
                    5,
                    2,
                    PlaygroundTheme::Dark,
                    window,
                );
                assert!(!Rc::ptr_eq(
                    f_font.notes[0].page_order_badge.as_ref().unwrap(),
                    &pre_font_b0
                ));

                cx.new(|_| EmptyView)
            });
            let _ = res.unwrap();
            (
                shared_state.note_flows["n-0"]
                    .order_badge
                    .as_ref()
                    .unwrap()
                    .1
                    .clone(),
                shared_state.note_flows["n-1"]
                    .order_badge
                    .as_ref()
                    .unwrap()
                    .1
                    .clone(),
                shared_state.note_flows["n-2"]
                    .order_badge
                    .as_ref()
                    .unwrap()
                    .1
                    .clone(),
            )
        });

        // 6. DPR change (scale_factor 1.0 -> 2.0) invalidates cached badges even with identical env_rev.
        let app_hidpi = Application::with_platform(HeadlessPlatform::new(1280, 800, 2.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app_hidpi.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let f_hidpi = render_scene(
                    &mut shared_state,
                    &base_snap,
                    5,
                    2,
                    PlaygroundTheme::Dark,
                    window,
                );
                for (idx, prev) in [b0_init, b1_init, b2_init].iter().enumerate() {
                    assert!(!Rc::ptr_eq(
                        f_hidpi.notes[idx].page_order_badge.as_ref().unwrap(),
                        prev
                    ));
                }
                cx.new(|_| EmptyView)
            })
            .unwrap();
        });
    }
}
