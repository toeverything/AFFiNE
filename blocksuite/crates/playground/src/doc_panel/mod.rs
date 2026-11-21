//! Document Outline (TOC) and DocInfo statistics drawer panel for [`PlaygroundView`].

mod lifecycle;

#[allow(unused_imports)]
pub(crate) use lifecycle::{
    WAKEUP_DIAGRAM_OR_MATH, WAKEUP_PDF, install_preview_wakeup, notify_preview_wakeup_kind,
};

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    rc::Rc,
};

use blocksuite_editor::{i18n::Key, scroll::ScrollAxis};
use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot},
    schema::ParagraphType,
};
use ui::{AnyElement, FontWeight, MouseButton, SharedString, div, prelude::*, px};
use y_octo::{Any, TextDeltaOp};

use crate::{
    PlaygroundView,
    theme::{Palette, TYPOGRAPHY},
};

const DOC_PANEL_CLOSE_ICON: &crate::theme::icons::IconDef = &crate::theme::icons::CLOSE;
const OUTLINE_ROW_HEIGHT: f32 = 28.0;
const OUTLINE_ROW_GAP: f32 = 4.0;
const OUTLINE_ROW_STRIDE: f32 = OUTLINE_ROW_HEIGHT + OUTLINE_ROW_GAP;
const OUTLINE_OVERSCAN: f32 = 192.0;

/// Active tab of the docked TOC / DocInfo panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocPanelTab {
    Outline,
    Info,
}

/// One heading entry extracted from the document tree for the TOC Outline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TocHeading {
    pub block_id: String,
    pub level: u8,
    pub text: String,
}

/// Summary statistics shown in the DocInfo panel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocStats {
    pub words: usize,
    pub chars: usize,
    pub blocks: usize,
    pub headings: usize,
    pub linked_docs: Vec<String>,
}

struct DocPanelRevision {
    page_id: Option<String>,
    generation: u64,
    // In-page edits advance the document revision, including a local page title change.
    doc_rev: u64,
}

impl DocPanelRevision {
    fn read(view: &PlaygroundView) -> Self {
        Self {
            page_id: view.page_id.clone(),
            generation: view.page_generation(),
            doc_rev: view.doc_rev,
        }
    }

    fn matches(&self, view: &PlaygroundView) -> bool {
        self.page_id.as_deref() == view.active_page_id()
            && self.generation == view.page_generation()
            && self.doc_rev == view.doc_rev
    }
}

struct CachedTocRow {
    block_id: SharedString,
    label: SharedString,
    indent: f32,
    weight: FontWeight,
    row_id: SharedString,
    snapshot_id: ui::SnapshotId,
}

impl From<TocHeading> for CachedTocRow {
    fn from(heading: TocHeading) -> Self {
        Self {
            row_id: format!("toc-{}", heading.block_id).into(),
            snapshot_id: ui::snap_id!("overlay.doc_panel.heading.{}", heading.block_id),
            block_id: heading.block_id.into(),
            label: heading.text.into(),
            indent: f32::from(heading.level.saturating_sub(1)) * 12.0,
            weight: if heading.level <= 2 {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            },
        }
    }
}

const STAT_LABELS: [(&str, Key); 5] = [
    ("words", Key::EditorDocPanelWords),
    ("characters", Key::EditorDocPanelCharacters),
    ("blocks", Key::EditorDocPanelBlocks),
    ("headings", Key::EditorDocPanelHeadings),
    ("references", Key::EditorDocPanelReferences),
];

struct CachedDocStats {
    values: [SharedString; STAT_LABELS.len()],
    linked_docs: Vec<SharedString>,
}

#[derive(Default)]
pub(crate) struct DocPanelCache {
    outline: Option<(DocPanelRevision, Rc<[CachedTocRow]>)>,
    stats: Option<(DocPanelRevision, u64, Rc<CachedDocStats>)>,
}

impl DocPanelCache {
    fn outline(&mut self, view: &PlaygroundView, snapshot: &PageSnapshot) -> Rc<[CachedTocRow]> {
        if let Some((key, rows)) = &self.outline
            && key.matches(view)
        {
            return Rc::clone(rows);
        }
        let rows: Rc<[_]> = extract_toc_headings(snapshot)
            .into_iter()
            .map(CachedTocRow::from)
            .collect();
        self.outline = Some((DocPanelRevision::read(view), Rc::clone(&rows)));
        rows
    }

    fn stats(&mut self, view: &PlaygroundView, snapshot: &PageSnapshot) -> Rc<CachedDocStats> {
        // A new linked document can change a title without an edit to the shown page.
        if let Some((key, env_rev, stats)) = &self.stats
            && key.matches(view)
            && *env_rev == view.env_rev
        {
            return Rc::clone(stats);
        }
        let stats = compute_doc_stats(snapshot, &view.page_titles);
        let stats = Rc::new(CachedDocStats {
            values: [
                stats.words,
                stats.chars,
                stats.blocks,
                stats.headings,
                stats.linked_docs.len(),
            ]
            .map(|count| count.to_string().into()),
            linked_docs: stats
                .linked_docs
                .into_iter()
                .map(SharedString::from)
                .collect(),
        });
        self.stats = Some((
            DocPanelRevision::read(view),
            view.env_rev,
            Rc::clone(&stats),
        ));
        stats
    }
}

fn outline_window(
    count: usize,
    viewport_height: f32,
    topbar_height: f32,
    scroll_y: f32,
) -> (f32, ScrollAxis, Range<usize>) {
    // Keep the gap after the last row in the scroll height.
    let content_h = count as f32 * OUTLINE_ROW_STRIDE;
    let list_h = content_h.min((viewport_height - topbar_height - 84.0).clamp(120.0, 460.0));
    let axis = ScrollAxis::new(scroll_y, content_h - list_h);
    let start = (axis.offset - OUTLINE_OVERSCAN).max(0.0);
    let end = axis.offset + list_h + OUTLINE_OVERSCAN;
    let first = (start / OUTLINE_ROW_STRIDE).floor() as usize;
    let last = ((end / OUTLINE_ROW_STRIDE).ceil() as usize).min(count);
    (list_h, axis, first..last)
}

fn heading_level(kind: &ParagraphType) -> Option<u8> {
    match kind {
        ParagraphType::H1 => Some(1),
        ParagraphType::H2 => Some(2),
        ParagraphType::H3 => Some(3),
        ParagraphType::H4 => Some(4),
        ParagraphType::H5 => Some(5),
        ParagraphType::H6 => Some(6),
        _ => None,
    }
}

/// Extract ordered H1–H6 headings from visible page notes.
pub fn extract_toc_headings(snapshot: &PageSnapshot) -> Vec<TocHeading> {
    let mut out = Vec::new();
    let Some(root) = &snapshot.root else {
        return out;
    };
    for note in root.children.iter().filter(|n| n.is_page_visible_note()) {
        for node in note.walk() {
            if let BlockContent::Paragraph { kind, text, .. } = &node.content
                && let Some(level) = heading_level(kind)
            {
                let title = text.plain.trim();
                let text = if title.is_empty() {
                    format!("Heading {level}")
                } else {
                    title.to_string()
                };
                out.push(TocHeading {
                    block_id: node.id.clone(),
                    level,
                    text,
                });
            }
        }
    }
    out
}

/// Compute deterministic word/character/block/heading counts and outgoing doc references.
pub fn compute_doc_stats(
    snapshot: &PageSnapshot,
    page_titles: &BTreeMap<String, String>,
) -> DocStats {
    let mut stats = DocStats::default();
    let Some(root) = &snapshot.root else {
        return stats;
    };
    let mut ref_ids = BTreeSet::new();
    let mut count_text = |s: &str| {
        stats.chars += s.chars().count();
        stats.words += s.split_whitespace().count();
    };
    stats.blocks += 1;
    collect_node_stats(root, &mut stats.headings, &mut count_text, &mut ref_ids);
    for note in root.children.iter().filter(|n| n.is_page_visible_note()) {
        for node in note.walk() {
            stats.blocks += 1;
            collect_node_stats(node, &mut stats.headings, &mut count_text, &mut ref_ids);
        }
    }
    stats.linked_docs = ref_ids
        .into_iter()
        .map(|id| {
            page_titles
                .get(&id)
                .filter(|t| !t.trim().is_empty())
                .cloned()
                .unwrap_or(id)
        })
        .collect();
    stats
}

fn collect_node_stats(
    node: &BlockNode,
    headings: &mut usize,
    count_text: &mut impl FnMut(&str),
    ref_ids: &mut BTreeSet<String>,
) {
    let collect_inline_refs = |delta: &[TextDeltaOp], refs: &mut BTreeSet<String>| {
        for op in delta {
            if let TextDeltaOp::Insert {
                format: Some(attrs),
                ..
            } = op
                && let Some(Any::Object(obj)) = attrs.get("reference")
                && let Some(Any::String(pid)) = obj.get("pageId")
            {
                refs.insert(pid.clone());
            }
        }
    };
    match &node.content {
        BlockContent::Page { title } => count_text(&title.plain),
        BlockContent::Paragraph { kind, text, .. } => {
            if heading_level(kind).is_some() {
                *headings += 1;
            }
            count_text(&text.plain);
            collect_inline_refs(&text.delta, ref_ids);
        }
        BlockContent::List { text, .. } | BlockContent::Callout { text, .. } => {
            count_text(&text.plain);
            collect_inline_refs(&text.delta, ref_ids);
        }
        BlockContent::Code { text, .. } => count_text(text),
        BlockContent::Table(table) => {
            for cell in table.cells.values() {
                count_text(&cell.text.plain);
                collect_inline_refs(&cell.text.delta, ref_ids);
            }
        }
        BlockContent::EmbedLinkedDoc { page_id, .. }
        | BlockContent::EmbedSyncedDoc { page_id, .. } => {
            if !page_id.is_empty() {
                ref_ids.insert(page_id.clone());
            }
        }
        _ => {}
    }
}

fn doc_panel_bounds(viewport_width: f32, rtl: bool) -> (f32, f32) {
    let panel_w = (viewport_width - 24.0).clamp(200.0, 268.0);
    let left = if rtl {
        12.0
    } else {
        (viewport_width - panel_w - 12.0).max(12.0)
    };
    (left, panel_w)
}

impl PlaygroundView {
    /// Open, switch, or close the TOC / DocInfo side panel.
    pub fn set_doc_panel_tab(&mut self, tab: Option<DocPanelTab>, cx: &mut ui::Context<Self>) {
        self.doc_panel_tab = tab;
        cx.notify();
    }

    /// Currently active TOC / DocInfo panel tab, if open.
    pub fn doc_panel_tab(&self) -> Option<DocPanelTab> {
        self.doc_panel_tab
    }

    /// Screen-space bounding rect of the open TOC / DocInfo side panel, if visible.
    pub(crate) fn doc_panel_screen_rect(
        &self,
        window: &ui::Window,
    ) -> Option<blocksuite_editor::block_flow::FlowRect> {
        let _ = self.doc_panel_tab?;
        let viewport = window.viewport_size();
        let viewport_width = f32::from(viewport.width).floor();
        let viewport_height = (f32::from(viewport.height) - self.topbar_height())
            .max(0.0)
            .floor();
        let (left, panel_w) = doc_panel_bounds(viewport_width, window.layout_direction().is_rtl());
        Some(blocksuite_editor::block_flow::FlowRect::new(
            left,
            self.topbar_height() + 12.0,
            panel_w,
            (viewport_height - 24.0).max(120.0),
        ))
    }

    /// Scroll to a block id in Page mode (used by TOC outline and comment navigation). A
    /// block below a collapsed block shows first: its folds open in local view state only,
    /// and the next frame puts it 24 px below the top edge.
    pub fn scroll_to_block(&mut self, block_id: &str, cx: &mut ui::Context<Self>) -> bool {
        let fresh_layout = self
            .layout
            .as_ref()
            .filter(|(key, _)| key.doc_rev == self.doc_rev)
            .map(|(_, layout)| layout);
        if let Some(y) = fresh_layout.and_then(|layout| layout.block(block_id).map(|b| b.y)) {
            self.scroll_y = (y - 24.0).clamp(0.0, self.max_scroll);
            self.reading_anchor = None;
            self.page_scroll_fling = None;
            self.editor.reveal = false;
        } else if let Some(snapshot) = self.snapshot.clone() {
            let revealed = self
                .flow
                .reveal_collapsed_ancestors(&snapshot, &[block_id.to_owned()]);
            let pending_in_page = fresh_layout.is_none()
                && snapshot
                    .root
                    .as_ref()
                    .is_some_and(|root| root.walk().any(|node| node.id == block_id));
            if !revealed && !pending_in_page {
                return false;
            }
            if revealed {
                self.env_rev = self.env_rev.wrapping_add(1);
            }
            self.page_scroll_fling = None;
            self.editor.reveal = false;
            self.reading_anchor = Some((block_id.to_owned(), 24.0));
        } else {
            return false;
        }
        cx.notify();
        true
    }

    #[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
    pub(crate) fn render_doc_panel_toggle(
        &self,
        palette: &Palette,
        compact: bool,
        cx: &mut ui::Context<Self>,
    ) -> impl IntoElement + use<> {
        let active = self.doc_panel_tab.is_some();
        let hover = palette.hover;
        let (fg, bg, border) = if active {
            (palette.brand, palette.brand.opacity(0.14), palette.brand)
        } else {
            (palette.text_primary, palette.background, palette.border)
        };
        let mut btn = div()
            .id("doc-panel-toggle")
            .flex_none()
            .h(px(crate::THEME_TOGGLE_SIZE))
            .rounded(px(8.0))
            .bg(bg)
            .border_1()
            .border_color(border)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .on_click(cx.listener(|this, _, _, cx| {
                this.doc_panel_tab = this.doc_panel_tab.is_none().then_some(DocPanelTab::Outline);
                cx.notify();
            }))
            .snapshot(
                ui::snap_id!("chrome.doc_panel_toggle"),
                Some(ui::snap_id!("chrome.topbar")),
            )
            .snapshot_focused(active)
            .snapshot_text(Key::EditorDocPanelOutline.t(self.locale));
        if compact {
            let bar = |w| div().w(px(w)).h(px(1.5)).rounded(px(1.0)).bg(fg);
            btn = btn.w(px(crate::THEME_TOGGLE_SIZE)).child(
                div()
                    .w(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(bar(14.0))
                    .child(bar(10.0))
                    .child(bar(12.0)),
            );
        } else {
            btn = btn
                .px(px(10.0))
                .child(Key::EditorDocPanelOutline.t(self.locale));
        }
        btn
    }

    pub(crate) fn render_doc_panel(
        &self,
        palette: &Palette,
        viewport_width: f32,
        viewport_height: f32,
        direction: ui::Direction,
        cx: &mut ui::Context<Self>,
    ) -> Option<AnyElement> {
        let tab = self.doc_panel_tab?;
        let snapshot = self.snapshot.as_ref()?;
        let narrow_viewport = viewport_width < 600.0;
        let (left, panel_w) = doc_panel_bounds(viewport_width, direction.is_rtl());
        let hover = palette.hover;

        let locale = self.locale;
        let tab_btn = |id: &'static str, label: Key, target: DocPanelTab| {
            let label = label.t(locale);
            let is_active = tab == target;
            let clear = ui::transparent_black();
            let (bg, border, fg) = if is_active {
                (palette.background, palette.border, palette.text_primary)
            } else {
                (clear, clear, palette.text_secondary)
            };
            div()
                .id(id)
                .flex_1()
                .h(px(28.0))
                .rounded(px(4.0))
                .bg(bg)
                .border_1()
                .border_color(border)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.doc_panel_tab = Some(target);
                    cx.notify();
                }))
                .snapshot(
                    ui::snap_id!("overlay.doc_panel.tab.{id}"),
                    Some(ui::snap_id!("overlay.doc_panel")),
                )
                .snapshot_focused(is_active)
                .snapshot_text(label)
                .child(label)
        };

        let mut body = div()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(10.0));

        match tab {
            DocPanelTab::Outline => {
                let rows = self.doc_panel_cache.borrow_mut().outline(self, snapshot);
                if rows.is_empty() {
                    body = body.child(
                        div()
                            .py(px(12.0))
                            .text_size(px(TYPOGRAPHY.font_xs_px))
                            .text_color(palette.text_secondary)
                            .child(Key::EditorDocPanelNoHeadings.t(self.locale)),
                    );
                } else {
                    let (list_h, axis, visible) = outline_window(
                        rows.len(),
                        viewport_height,
                        self.topbar_height(),
                        self.doc_panel_scroll_y,
                    );
                    let mut list_inner = div()
                        .absolute()
                        .left(px(0.0))
                        .right(px(0.0))
                        .top(px(visible.start as f32 * OUTLINE_ROW_STRIDE - axis.offset))
                        .flex()
                        .flex_col()
                        .gap(px(OUTLINE_ROW_GAP));
                    for row in &rows[visible] {
                        let target_id = row.block_id.clone();
                        let label = row.label.clone();
                        list_inner = list_inner.child(
                            div()
                                .id(row.row_id.clone())
                                .h(px(OUTLINE_ROW_HEIGHT))
                                .pl(px(8.0 + row.indent))
                                .pr(px(8.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover))
                                .text_size(px(TYPOGRAPHY.font_xs_px))
                                .font_weight(row.weight)
                                .text_color(palette.text_primary)
                                .truncate()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.scroll_to_block(&target_id, cx);
                                    if narrow_viewport {
                                        this.doc_panel_tab = None;
                                        cx.notify();
                                    }
                                }))
                                .snapshot(
                                    row.snapshot_id.to_owned(),
                                    Some(ui::snap_id!("overlay.doc_panel")),
                                )
                                .snapshot_text(label.clone())
                                .child(label),
                        );
                    }
                    body = body.child(
                        div()
                            .id("doc-panel-outline-scroll")
                            .relative()
                            .h(px(list_h))
                            .w_full()
                            .overflow_hidden()
                            .on_scroll(cx.listener(move |this, ev: &ui::ScrollEvent, _, cx| {
                                let (_, dy) = blocksuite_editor::scroll::wheel_delta(ev, list_h);
                                let mut axis = ScrollAxis::new(this.doc_panel_scroll_y, axis.max);
                                if axis.apply(dy) {
                                    this.doc_panel_scroll_y = axis.offset;
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            }))
                            .child(list_inner),
                    );
                }
            }
            DocPanelTab::Info => {
                let stats = self.doc_panel_cache.borrow_mut().stats(self, snapshot);
                for ((id, key), val) in STAT_LABELS.into_iter().zip(stats.values.iter().cloned()) {
                    let snap_id = ui::snap_id!("overlay.doc_panel.stat.{id}");
                    let key = key.t(self.locale);
                    body = body.child(
                        div()
                            .h(px(28.0))
                            .px(px(6.0))
                            .flex()
                            .items_center()
                            .text_size(px(TYPOGRAPHY.font_xs_px))
                            .child(div().flex_1().text_color(palette.text_secondary).child(key))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_primary)
                                    .snapshot(snap_id, Some(ui::snap_id!("overlay.doc_panel")))
                                    .snapshot_text(val.clone())
                                    .child(val),
                            ),
                    );
                }
                if !stats.linked_docs.is_empty() {
                    body = body.child(
                        div()
                            .pt(px(6.0))
                            .px(px(6.0))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_secondary)
                            .child(Key::EditorDocPanelLinkedDocuments.t(self.locale)),
                    );
                    for title in &stats.linked_docs {
                        body = body.child(
                            div()
                                .px(px(6.0))
                                .py(px(2.0))
                                .text_size(px(TYPOGRAPHY.font_xs_px))
                                .text_color(palette.brand)
                                .truncate()
                                .child(title.clone()),
                        );
                    }
                }
            }
        }

        Some(
            div()
                .id("doc-panel")
                .absolute()
                .left(px(left))
                .top(px(self.topbar_height() + 8.0))
                .w(px(panel_w))
                .overflow_hidden()
                .rounded(px(10.0))
                .bg(palette.panel)
                .border_1()
                .border_color(palette.border)
                .flex()
                .flex_col()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .snapshot(
                    ui::snap_id!("overlay.doc_panel"),
                    Some(ui::snap_id!("root.canvas")),
                )
                .child(
                    div()
                        .p(px(6.0))
                        .bg(palette.background_secondary)
                        .border_b_1()
                        .border_color(palette.border)
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(tab_btn(
                            "outline",
                            Key::EditorDocPanelOutline,
                            DocPanelTab::Outline,
                        ))
                        .child(tab_btn(
                            "info",
                            Key::EditorDocPanelDocInfo,
                            DocPanelTab::Info,
                        ))
                        .child({
                            let close_ink = palette.text_secondary;
                            div()
                                .id("doc-panel-close")
                                .flex_none()
                                .w(px(28.0))
                                .h(px(28.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.doc_panel_tab = None;
                                    cx.notify();
                                }))
                                .snapshot(
                                    ui::snap_id!("overlay.doc_panel.close"),
                                    Some(ui::snap_id!("overlay.doc_panel")),
                                )
                                .snapshot_text(Key::EditorCommonClose.t(self.locale))
                                .child(
                                    ui::canvas(
                                        |_, _, _| (),
                                        move |bounds, (), window, cx| {
                                            crate::theme::IconPaint::from_def(DOC_PANEL_CLOSE_ICON)
                                                .paint(bounds, close_ink, window, cx);
                                        },
                                    )
                                    .w(px(16.0))
                                    .h(px(16.0))
                                    .flex_none(),
                                )
                        }),
                )
                .child(body)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, Modifiers, MouseMoveEvent,
        PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, WindowBounds,
        WindowOptions, point, px, size,
    };

    use super::{
        CachedDocStats, CachedTocRow, DOC_PANEL_CLOSE_ICON, DocPanelTab, compute_doc_stats,
        extract_toc_headings, outline_window,
    };
    use crate::{DocState, HOME_PAGE_ID, PlaygroundView, showcase::ShowcaseSeed, tests::open};

    const LINKED_PAGE: &str = "doc:linked";

    fn panel_document(count: usize) -> DocState {
        let mut state = DocState::new("doc-panel-tests", 7000).unwrap();
        for (page_id, title, count) in [(HOME_PAGE_ID, "Home", count), (LINKED_PAGE, "Linked", 1)] {
            state.workspace.create_page(page_id, title, 1).unwrap();
            let page = state.workspace.page_mut(page_id).unwrap();
            let mut seed = ShowcaseSeed { page, now_ms: 0 };
            seed.add(
                "root",
                BlockSpec::Page {
                    title: title.into(),
                },
                None,
            )
            .unwrap();
            seed.add("note", BlockSpec::Note { xywh: None }, Some("root"))
                .unwrap();
            for i in 0..count {
                seed.paragraph(&format!("h-{i}"), ParagraphType::H2, title, "note")
                    .unwrap();
                seed.paragraph(&format!("p-{i}"), ParagraphType::Text, "Body", "note")
                    .unwrap();
            }
            if page_id == HOME_PAGE_ID {
                for (block_id, target) in [("self-link", HOME_PAGE_ID), ("other-link", LINKED_PAGE)]
                {
                    seed.add(
                        block_id,
                        BlockSpec::EmbedLinkedDoc {
                            page_id: target.into(),
                            style: "horizontal".into(),
                            caption: String::new(),
                        },
                        Some("note"),
                    )
                    .unwrap();
                }
            }
        }
        state
    }

    #[test]
    fn doc_panel_reuses_caches_and_keeps_outline_geometry_and_navigation() {
        let session = open(1280, 800, Default::default());
        session.view(|view, cx| view.set_document(panel_document(500), cx));
        let mut outline = None;
        let mut info = None;
        let mut rebuilds = [0, 0];
        let mut max_range_len = 0;
        let mut first_row_y = 0.0;

        for scroll_y in [
            0.0, 0.0, -5.0, 32.0, 512.0, 1214.5, 2000.0, 8000.0, 15540.0, 16000.0,
        ] {
            session.view(|view, cx| {
                view.doc_panel_scroll_y = scroll_y;
                view.set_doc_panel_tab(Some(DocPanelTab::Outline), cx);
            });
            let (frame, _) = session.frame();
            let (rows, topbar) = session.view(|view, _| {
                let cache = view.doc_panel_cache.borrow();
                (
                    Rc::clone(&cache.outline.as_ref().unwrap().1),
                    view.topbar_height(),
                )
            });
            if outline
                .as_ref()
                .is_none_or(|previous| !Rc::ptr_eq(previous, &rows))
            {
                outline = Some(Rc::clone(&rows));
                rebuilds[0] += 1;
            }
            assert_eq!(rows.len(), 500);
            let (height, axis, visible) = outline_window(rows.len(), 800.0, topbar, scroll_y);
            let range_len = visible.len();
            max_range_len = max_range_len.max(range_len);
            assert!(range_len <= 30);
            let leading = visible.start as f32 * 32.0;
            let trailing = (rows.len() - visible.end) as f32 * 32.0;
            assert_eq!(leading + range_len as f32 * 32.0 + trailing, 16000.0);
            assert_eq!((height, axis.max), (460.0, 15540.0));
            assert_eq!(axis.offset, scroll_y.clamp(0.0, 15540.0));

            let row = (axis.offset / 32.0).ceil() as usize;
            let bounds =
                frame.elements[format!("overlay.doc_panel.heading.h-{row}").as_str()].bounds;
            if scroll_y == 0.0 {
                first_row_y = bounds.y;
            }
            assert_eq!(bounds.height, 28.0);
            let expected_y = first_row_y + row as f32 * 32.0 - axis.offset;
            assert!((bounds.y - expected_y).abs() <= 1.0);
            let recorded_rows = frame
                .elements
                .keys()
                .filter(|id| id.starts_with("overlay.doc_panel.heading."))
                .count();
            assert!((1..=range_len).contains(&recorded_rows));
            if axis.offset == axis.max {
                let last = frame.elements["overlay.doc_panel.heading.h-499"].bounds;
                assert_eq!(last.y + last.height, first_row_y + height - 4.0);
            }

            session.view(|view, cx| view.set_doc_panel_tab(Some(DocPanelTab::Info), cx));
            session.frame();
            let stats = session.view(|view, _| {
                Rc::clone(&view.doc_panel_cache.borrow().stats.as_ref().unwrap().2)
            });
            if info
                .as_ref()
                .is_none_or(|previous| !Rc::ptr_eq(previous, &stats))
            {
                info = Some(stats);
                rebuilds[1] += 1;
            }
        }
        assert_eq!(rebuilds, [1, 1]);
        assert_eq!(max_range_len, 28);

        session.view(|view, cx| view.set_doc_panel_tab(Some(DocPanelTab::Outline), cx));
        let (frame, _) = session.frame();
        let row = frame.elements["overlay.doc_panel.heading.h-499"].bounds;
        let position = point(px(row.x + row.width / 2.0), px(row.y + row.height / 2.0));
        session
            .headless
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Modifiers::default(),
            }));
        session
            .headless
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.0), px(7539.5))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
        let (frame, _) = session.frame();
        session.view(|view, _| {
            assert_eq!(view.doc_panel_scroll_y, 8000.5);
            assert_eq!(view.scroll_y, 0.0);
        });

        let heading = frame.elements["overlay.doc_panel.heading.h-256"].bounds;
        session.headless.simulate_click(point(
            px(heading.x + heading.width / 2.0),
            px(heading.y + heading.height / 2.0),
        ));
        let (frame, _) = session.frame();
        let target = frame.elements["page.block.h-256"].bounds;
        session.view(|view, _| {
            assert!((target.y - (view.topbar_height() + 24.0)).abs() <= 1.0);
            assert_eq!(view.doc_panel_scroll_y, 8000.5);
            assert_eq!(view.doc_panel_tab(), Some(DocPanelTab::Outline));
        });
    }

    fn compare_with_uncached(view: &PlaygroundView) -> (Rc<[CachedTocRow]>, Rc<CachedDocStats>) {
        let snapshot = view.page_snapshot().unwrap();
        let mut cache = view.doc_panel_cache.borrow_mut();
        let outline = cache.outline(view, snapshot);
        let stats = cache.stats(view, snapshot);
        let expected_rows = extract_toc_headings(snapshot);
        assert_eq!(outline.len(), expected_rows.len());
        for (row, expected) in outline.iter().zip(expected_rows) {
            assert_eq!(row.block_id.as_str(), expected.block_id);
            assert_eq!(row.label.as_str(), expected.text);
            assert_eq!(row.indent, f32::from(expected.level - 1) * 12.0);
        }
        let expected = compute_doc_stats(snapshot, &view.page_titles);
        assert_eq!(
            stats
                .values
                .each_ref()
                .map(|text| text.as_str().parse::<usize>().unwrap()),
            [
                expected.words,
                expected.chars,
                expected.blocks,
                expected.headings,
                expected.linked_docs.len()
            ],
        );
        assert!(
            stats
                .linked_docs
                .iter()
                .map(|title| title.as_str())
                .eq(expected.linked_docs.iter().map(String::as_str))
        );
        (outline, stats)
    }

    #[test]
    fn doc_info_updates_when_a_linked_document_is_created() {
        use crate::directory::{EditorDocMode, InMemoryDocDirectory};

        let mut state = panel_document(1);
        let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        ShowcaseSeed { page, now_ms: 0 }
            .add(
                "future-link",
                BlockSpec::EmbedLinkedDoc {
                    page_id: "doc:linked-1".into(),
                    style: "horizontal".into(),
                    caption: String::new(),
                },
                Some("note"),
            )
            .unwrap();

        let session = open(1280, 800, Default::default());
        session.view(|view, cx| {
            view.set_document(state, cx);
            view.set_doc_directory(Box::new(InMemoryDocDirectory::with_namespace("doc:linked")));
            let (old_outline, old_info) = compare_with_uncached(view);
            assert!(
                old_info
                    .linked_docs
                    .iter()
                    .any(|title| title.as_str() == "doc:linked-1")
            );
            let revision = (view.doc_rev, view.page_generation());
            let env_rev = view.env_rev;

            let created = view
                .create_linked_doc("New title", EditorDocMode::Page, None)
                .unwrap();
            assert_eq!(created.id.as_str(), "doc:linked-1");
            assert_eq!((view.doc_rev, view.page_generation()), revision);
            assert!(view.env_rev > env_rev);

            let snapshot = view.page_snapshot().unwrap();
            let new_info = view.doc_panel_cache.borrow_mut().stats(view, snapshot);
            assert!(
                new_info
                    .linked_docs
                    .iter()
                    .any(|title| title.as_str() == "New title"),
                "The cached reference must show the title of the new document"
            );
            assert!(!Rc::ptr_eq(&old_info, &new_info));
            let (outline, _) = compare_with_uncached(view);
            assert!(Rc::ptr_eq(&old_outline, &outline));
        });
    }

    #[test]
    fn doc_panel_refreshes_after_local_edits_remote_sync_linked_rename_and_page_switch() {
        let session = open(1280, 800, Default::default());
        session.view(|view, cx| {
            view.set_document(panel_document(2), cx);
            let mut previous = compare_with_uncached(view);
            let mut check_refresh = |view: &PlaygroundView| {
                let (outline, stats) = compare_with_uncached(view);
                assert!(!Rc::ptr_eq(&outline, &previous.0));
                assert!(!Rc::ptr_eq(&stats, &previous.1));
                previous = (outline, stats);
            };
            let generation = view.page_generation();
            for (id, replacement) in [
                ("p-0", "New body text"),
                ("h-0", "New heading"),
                ("root", "New home title"),
            ] {
                let commit = view
                    .page_mut()
                    .unwrap()
                    .splice_editable_text(id, &[(0..4, replacement)], 600_000)
                    .unwrap();
                view.did_edit_in(commit, Some(id), None, cx);
                assert_eq!(view.page_generation(), generation);
                check_refresh(view);
            }
            assert_eq!(view.page_titles[HOME_PAGE_ID], "New home title");

            let mut peer = PageDocSession::new(HOME_PAGE_ID, 7001).unwrap();
            peer.apply_remote_update_v1(&view.page().unwrap().encode_update_v1().unwrap())
                .unwrap();
            let update = peer
                .splice_editable_text("h-1", &[(0..4, "Peer heading")], 600_600)
                .unwrap()
                .unwrap()
                .update;
            view.page_mut()
                .unwrap()
                .apply_remote_update_v1(&update)
                .unwrap();
            view.refresh_document();
            assert_eq!(view.page_generation(), generation);
            check_refresh(view);

            let env_rev = view.env_rev;
            view.state
                .workspace
                .set_page_title(LINKED_PAGE, "Renamed link")
                .unwrap();
            view.refresh_document();
            assert!(view.env_rev > env_rev);
            assert_eq!(view.page_generation(), generation);
            check_refresh(view);

            view.set_active_page_id(LINKED_PAGE, cx);
            assert_eq!(view.active_page_id(), Some(LINKED_PAGE));
            check_refresh(view);
        });
    }

    #[test]
    fn doc_panel_close_button_paints_official_close_svg_icon() {
        assert_eq!(DOC_PANEL_CLOSE_ICON, &crate::theme::icons::CLOSE);
        assert_eq!(DOC_PANEL_CLOSE_ICON.name, "CloseIcon");

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone())
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..Default::default()
                    },
                    |_w, cx| {
                        cx.new(|cx| {
                            let mut view = PlaygroundView::new(cx);
                            view.set_doc_panel_tab(Some(DocPanelTab::Outline), cx);
                            view
                        })
                    },
                )
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |_v, window, _cx| {
                let close = window.frame_snapshot().elements["overlay.doc_panel.close"].bounds;
                let img = window
                    .render_to_image()
                    .expect("render doc_panel close button");
                let bg = img.get_pixel(close.x as u32 + 2, close.y as u32 + 2).0;
                let x0 = (close.x + 6.0).floor() as u32;
                let y0 = (close.y + 6.0).floor() as u32;
                let mut ink_pixels = 0usize;
                for py in y0..y0 + 16 {
                    for px_x in x0..x0 + 16 {
                        if img.get_pixel(px_x, py).0 != bg {
                            ink_pixels += 1;
                        }
                    }
                }
                assert!(
                    ink_pixels >= 16,
                    "doc_panel close button must paint visible CloseIcon SVG pixels; close={close:?}, ink_pixels={ink_pixels}"
                );
            })
            .unwrap();
        });
    }
}
