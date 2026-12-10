//! Document Outline (TOC) and DocInfo statistics drawer panel for [`PlaygroundView`].

mod lifecycle;

#[allow(unused_imports)]
pub(crate) use lifecycle::{
    WAKEUP_DIAGRAM_OR_MATH, WAKEUP_PDF, install_preview_wakeup, notify_preview_wakeup_kind,
};

use std::collections::{BTreeMap, BTreeSet};

use blocksuite_editor::i18n::Key;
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
            .snapshot("chrome.doc_panel_toggle", Some("chrome.topbar"))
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
                    Some("overlay.doc_panel"),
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
                let headings = extract_toc_headings(snapshot);
                if headings.is_empty() {
                    body = body.child(
                        div()
                            .py(px(12.0))
                            .text_size(px(TYPOGRAPHY.font_xs_px))
                            .text_color(palette.text_secondary)
                            .child(Key::EditorDocPanelNoHeadings.t(self.locale)),
                    );
                } else {
                    let row_stride = 32.0;
                    let content_h = headings.len() as f32 * row_stride;
                    let max_list_h =
                        (viewport_height - self.topbar_height() - 84.0).clamp(120.0, 460.0);
                    let list_h = content_h.min(max_list_h);
                    let max_scroll = (content_h - list_h).max(0.0);
                    let scroll_y = self.doc_panel_scroll_y.clamp(0.0, max_scroll);
                    let mut list_inner = div()
                        .absolute()
                        .left(px(0.0))
                        .right(px(0.0))
                        .top(px(-scroll_y))
                        .flex()
                        .flex_col()
                        .gap(px(4.0));
                    for h in headings {
                        let indent = f32::from(h.level.saturating_sub(1)) * 12.0;
                        let target_id = h.block_id.clone();
                        let label = SharedString::from(h.text.clone());
                        let snap_id = ui::snap_id!("overlay.doc_panel.heading.{}", h.block_id);
                        list_inner = list_inner.child(
                            div()
                                .id(SharedString::from(format!("toc-{}", h.block_id)))
                                .h(px(28.0))
                                .pl(px(8.0 + indent))
                                .pr(px(8.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover))
                                .text_size(px(TYPOGRAPHY.font_xs_px))
                                .font_weight(if h.level <= 2 {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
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
                                .snapshot(snap_id, Some("overlay.doc_panel"))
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
                                let mut axis = blocksuite_editor::scroll::ScrollAxis::new(
                                    this.doc_panel_scroll_y,
                                    max_scroll,
                                );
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
                let stats = compute_doc_stats(snapshot, &self.page_titles);
                for (id, key, val) in [
                    ("words", Key::EditorDocPanelWords, stats.words.to_string()),
                    (
                        "characters",
                        Key::EditorDocPanelCharacters,
                        stats.chars.to_string(),
                    ),
                    (
                        "blocks",
                        Key::EditorDocPanelBlocks,
                        stats.blocks.to_string(),
                    ),
                    (
                        "headings",
                        Key::EditorDocPanelHeadings,
                        stats.headings.to_string(),
                    ),
                    (
                        "references",
                        Key::EditorDocPanelReferences,
                        stats.linked_docs.len().to_string(),
                    ),
                ] {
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
                                    .snapshot(snap_id, Some("overlay.doc_panel"))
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
                    for title in stats.linked_docs {
                        body = body.child(
                            div()
                                .px(px(6.0))
                                .py(px(2.0))
                                .text_size(px(TYPOGRAPHY.font_xs_px))
                                .text_color(palette.brand)
                                .truncate()
                                .child(title),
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
                .snapshot("overlay.doc_panel", Some("root.canvas"))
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
                                .snapshot("overlay.doc_panel.close", Some("overlay.doc_panel"))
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
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point,
        px, size,
    };

    use super::{DOC_PANEL_CLOSE_ICON, DocPanelTab};
    use crate::PlaygroundView;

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
