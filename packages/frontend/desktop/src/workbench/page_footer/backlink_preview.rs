//! Collapsible per-document backlink groups and block context excerpts for the Page Footer.

use std::collections::BTreeSet;

use affine_i18n::Key;
use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText},
    refs::extract_outbound_doc_refs,
};
use ui::{
    Div, ElementId, Entity, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled as _;
use ui_tokens::icons;
use y_octo::{Any, TextDeltaOp, TextInsert};

use super::{DesktopShellView, FooterLinkItem, LINK_ROW_HEIGHT, link_row_element_id};
use crate::{DesktopFlexExt, DesktopPalette, doc_store::DesktopDocStore};

pub(super) const EXCERPT_ROW_HEIGHT: f32 = 34.0;
const MAX_EXCERPT_CHARS: usize = 160;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct BacklinkExcerpt {
    pub(super) block_id: String,
    pub(super) preview: String,
    pub(super) is_edgeless: bool,
}

fn truncate_excerpt(raw: &str) -> String {
    let trimmed = raw.trim().replace('\n', " ");
    let mut chars = trimmed.chars();
    let collected: String = chars.by_ref().take(MAX_EXCERPT_CHARS).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

fn block_is_in_edgeless_only_note(snapshot: &PageSnapshot, block_id: &str) -> bool {
    let Some(root) = snapshot.root.as_ref() else {
        return false;
    };
    fn contains_block(node: &BlockNode, target: &str) -> bool {
        node.id == target || node.children.iter().any(|c| contains_block(c, target))
    }
    for child in &root.children {
        if let BlockContent::Note {
            display_mode: NoteDisplayMode::EdgelessOnly,
            ..
        } = child.content
            && contains_block(child, block_id)
        {
            return true;
        }
    }
    false
}

/// Expand `rich.delta` into human-readable plain text by resolving inline `@Doc` references
/// (`attributes.reference.pageId`) and inline `latex` equations. A reference shows the title of
/// its document, `Untitled` for an empty title, and `Page not found` for a document that is gone
/// or in the trash.
pub(crate) fn expand_rich_text_plain(
    store: &DesktopDocStore,
    rich: &RichText,
    locale: Locale,
) -> String {
    if rich.delta.is_empty() {
        return rich.plain.clone();
    }
    let mut out = String::new();
    for op in &rich.delta {
        let TextDeltaOp::Insert { insert, format } = op else {
            continue;
        };
        if let Some(attrs) = format {
            if let Some(Any::Object(reference)) = attrs.get("reference")
                && let Some(Any::String(page_id)) = reference.get("pageId")
            {
                let label = match store.get_doc(page_id) {
                    Some(entry) if !entry.meta.trashed => {
                        let trimmed = entry.meta.title.trim();
                        if trimmed.is_empty() {
                            Key::DocPageHeaderUntitled.t(locale)
                        } else {
                            trimmed
                        }
                    }
                    _ => Key::ShellWorkbenchPageNotFound.t(locale),
                };
                out.push_str(label);
                continue;
            }
            if let Some(Any::String(latex)) = attrs.get("latex") {
                out.push_str(latex);
                continue;
            }
        }
        if let TextInsert::Text(text) = insert {
            out.push_str(text);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn missing_document_references_follow_the_shell_language() {
        let state =
            crate::DesktopAppState::seed_showcase(ui_tokens::ThemeMode::Light, "2026-12-07");
        let mut reference = y_octo::AHashMap::default();
        reference.insert("pageId".into(), Any::String("missing-doc".into()));
        let rich = RichText {
            plain: " ".into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some(BTreeMap::from([(
                    "reference".into(),
                    Any::Object(Box::new(reference)),
                )])),
            }],
        };
        for (locale, expected) in [
            (Locale::En, "Page not found"),
            (Locale::ZhHans, "404 - 页面未找到"),
        ] {
            assert_eq!(
                expand_rich_text_plain(&state.store, &rich, locale),
                expected
            );
        }
    }

    #[test]
    fn backlink_preview_indent_mirrors_between_ltr_and_rtl() {
        use ui::{
            AppContext as _, Application, Bounds, Context, Direction, HeadlessPlatform,
            IntoElement, Render, Window, WindowBounds, WindowOptions, point, size,
        };
        use ui_tokens::ThemeMode;

        use crate::{DesktopAppState, workbench::page_header::doc_icon::DocFallbackIcon};

        struct Probe {
            shell: Entity<DesktopShellView>,
            item: FooterLinkItem,
            direction: Direction,
        }

        impl Render for Probe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(300.0)).child(render_backlink_doc_section(
                    0,
                    "ws-1",
                    "doc-target",
                    &self.item,
                    "Untitled",
                    true,
                    self.direction,
                    crate::palette_for(ThemeMode::Light),
                    &self.shell,
                ))
            }
        }

        let platform = HeadlessPlatform::new(400, 200, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let item = FooterLinkItem {
            id: "doc-src".to_owned(),
            title: "Source".to_owned(),
            kind: DocFallbackIcon::Page,
            excerpts: vec![BacklinkExcerpt {
                block_id: "blk-1".to_owned(),
                preview: "Referenced line".to_owned(),
                is_edgeless: false,
            }],
        };
        let measure = |direction| {
            let win = app.update(|cx| {
                crate::register_desktop_fonts(cx).unwrap();
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(400.0), px(200.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        let shell = cx.new(|cx| {
                            DesktopShellView::new(
                                DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07"),
                                cx,
                            )
                        });
                        cx.new(|_| Probe {
                            shell,
                            item: item.clone(),
                            direction,
                        })
                    },
                )
                .unwrap()
            });
            let hw = platform.windows().pop().unwrap();
            hw.request_frame();
            let snap = app.update(|cx| {
                win.update(cx, |_, w, _| w.frame_snapshot().clone())
                    .unwrap()
            });
            let preview = snap.elements["desktop.page_footer.backlink.preview.doc-src"].bounds;
            let excerpt =
                snap.elements["desktop.page_footer.backlink.excerpt.doc-src.blk-1"].bounds;
            (
                excerpt.x - preview.x,
                (preview.x + preview.width) - (excerpt.x + excerpt.width),
            )
        };

        let (ltr_left, ltr_right) = measure(Direction::Ltr);
        let (rtl_left, rtl_right) = measure(Direction::Rtl);
        assert_eq!((ltr_left, ltr_right), (22.0, 0.0));
        assert_eq!((rtl_left, rtl_right), (0.0, 22.0));
    }
}

fn block_preview_text(
    store: &DesktopDocStore,
    node: &BlockNode,
    fallback_title: &str,
    locale: Locale,
) -> String {
    let raw = match &node.content {
        BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
            expand_rich_text_plain(store, text, locale)
        }
        BlockContent::Frame { title, .. } => expand_rich_text_plain(store, title, locale),
        BlockContent::Database(db) => expand_rich_text_plain(store, &db.title, locale),
        BlockContent::Code { text, .. } => text.lines().next().unwrap_or_default().to_owned(),
        BlockContent::Latex { latex } => latex.clone(),
        BlockContent::EmbedLinkedDoc { caption, .. }
        | BlockContent::EmbedSyncedDoc { caption, .. } => caption.clone(),
        _ => String::new(),
    };
    let preview = truncate_excerpt(&raw);
    if preview.is_empty() {
        truncate_excerpt(fallback_title)
    } else {
        preview
    }
}

/// Collect block-level context excerpts in `source_doc_id` that reference `target_doc_id`.
pub(super) fn collect_backlink_excerpts(
    store: &DesktopDocStore,
    source_doc_id: &str,
    target_doc_id: &str,
    fallback_title: &str,
    locale: Locale,
) -> Vec<BacklinkExcerpt> {
    let Some(entry) = store.get_doc(source_doc_id) else {
        return Vec::new();
    };
    let edges = extract_outbound_doc_refs(entry.snapshot());
    let mut seen_blocks = BTreeSet::new();
    let mut excerpts = Vec::new();
    for edge in edges {
        if edge.target_doc_id != target_doc_id || !seen_blocks.insert(edge.source_block_id.clone())
        {
            continue;
        }
        let Some(node) = entry.snapshot().block(&edge.source_block_id) else {
            continue;
        };
        let preview = block_preview_text(store, node, fallback_title, locale);
        if preview.is_empty() {
            continue;
        }
        let is_edgeless = block_is_in_edgeless_only_note(entry.snapshot(), &edge.source_block_id);
        excerpts.push(BacklinkExcerpt {
            block_id: edge.source_block_id,
            preview,
            is_edgeless,
        });
    }
    excerpts
}

fn backlink_snap(pane_idx: usize, suffix: &str) -> ui::SnapshotId {
    if pane_idx == 0 {
        ui::snap_id!("desktop.page_footer.backlink{suffix}")
    } else {
        ui::snap_id!("desktop.pane.{pane_idx}.page_footer.backlink{suffix}")
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_backlink_doc_section(
    pane_idx: usize,
    ws_id: &str,
    doc_id: &str,
    item: &FooterLinkItem,
    untitled_label: &'static str,
    expanded: bool,
    direction: ui::Direction,
    palette: DesktopPalette,
    shell_entity: &Entity<DesktopShellView>,
) -> Div {
    let target_id = &item.id;
    let label: SharedString = if item.title.trim().is_empty() {
        SharedString::new_static(untitled_label)
    } else {
        item.title.clone().into()
    };
    let icon = item.kind.icon_svg();
    let click_shell = shell_entity.downgrade();
    let nav_ws = ws_id.to_owned();
    let nav_id = target_id.clone();

    let mut header = div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .min_h(px(LINK_ROW_HEIGHT))
        .child(
            div()
                .id(link_row_element_id(pane_idx, "backlinks", target_id))
                .snapshot(
                    backlink_snap(pane_idx, &format!(".{target_id}")),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .snapshot_text(label.clone())
                .flex()
                .items_center()
                .gap(px(6.0))
                .flex_1()
                .min_w_0()
                .min_h(px(LINK_ROW_HEIGHT))
                .px(px(6.0))
                .rounded(px(6.0))
                .text_size(px(13.0))
                .text_color(palette.text_primary)
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_overlay))
                .on_click(move |event, _, app| {
                    let modifiers = event.modifiers();
                    let _ = click_shell.update(app, |shell, cx| {
                        if shell.state.store.active_workspace().id != nav_ws {
                            return;
                        }
                        if modifiers.shift {
                            shell.state.open_peek_view_with_mode(&nav_id, None);
                        } else if modifiers.platform || modifiers.control {
                            shell.state.open_header_doc_in_new_tab(&nav_id);
                        } else {
                            shell.state.open_doc_in_active_pane(&nav_id);
                        }
                        cx.notify();
                    });
                })
                .child(
                    svg()
                        .data(icon)
                        .size(px(16.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_muted),
                )
                .child(div().min_w_0().truncate().child(label)),
        );

    if !item.excerpts.is_empty() {
        let toggle_shell = shell_entity.downgrade();
        let toggle_key = (ws_id.to_owned(), doc_id.to_owned(), target_id.clone());
        let chevron = if expanded {
            icons::TOGGLE_DOWN
        } else {
            icons::TOGGLE_RIGHT
        };
        let count_text = format!("{}", item.excerpts.len());
        header = header.child(
            div()
                .id(ElementId::NamedInteger(
                    SharedString::new_static("page-footer-backlink-toggle"),
                    ui::hash(&(pane_idx, target_id.as_str())),
                ))
                .snapshot(
                    backlink_snap(pane_idx, &format!(".toggle.{target_id}")),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .snapshot_text(count_text.clone())
                .flex()
                .items_center()
                .gap(px(2.0))
                .h(px(24.0))
                .px(px(6.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .text_size(px(12.0))
                .text_color(palette.text_muted)
                .hover(move |s| s.bg(palette.hover_overlay))
                .child(count_text)
                .child(
                    svg()
                        .data(chevron.svg.as_bytes())
                        .size(px(14.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_muted),
                )
                .on_click(move |_, _, app| {
                    let key = toggle_key.clone();
                    let _ = toggle_shell.update(app, |shell, cx| {
                        let mut cache = shell.page_footer_cache.borrow_mut();
                        if !cache.expanded_backlink_docs.remove(&key) {
                            cache.expanded_backlink_docs.insert(key);
                        }
                        cx.notify();
                    });
                }),
        );
    }

    let mut section = div().flex().flex_col().gap(px(2.0)).child(header);
    if expanded && !item.excerpts.is_empty() {
        let mut previews = div()
            .snapshot(
                backlink_snap(pane_idx, &format!(".preview.{target_id}")),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .flex()
            .flex_col()
            .gap(px(4.0))
            .ps(px(22.0), direction)
            .py(px(2.0));
        for excerpt in &item.excerpts {
            let preview_label: SharedString = if excerpt.is_edgeless {
                format!("[Edgeless] {}", excerpt.preview).into()
            } else {
                excerpt.preview.clone().into()
            };
            let click_shell = shell_entity.downgrade();
            let nav_ws = ws_id.to_owned();
            let nav_doc = target_id.clone();
            let nav_block = excerpt.block_id.clone();
            previews = previews.child(
                div()
                    .id(ElementId::NamedInteger(
                        SharedString::new_static("page-footer-backlink-excerpt"),
                        ui::hash(&(pane_idx, target_id.as_str(), excerpt.block_id.as_str())),
                    ))
                    .snapshot(
                        backlink_snap(
                            pane_idx,
                            &format!(".excerpt.{target_id}.{}", excerpt.block_id),
                        ),
                        Some(ui::snap_id!("desktop.workbench")),
                    )
                    .snapshot_text(preview_label.clone())
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.bg_surface)
                    .hover(move |s| s.bg(palette.hover_overlay))
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .line_height(px(18.0))
                    .text_color(palette.text_secondary)
                    .child(div().min_w_0().truncate().child(preview_label))
                    .on_click(move |_, _, app| {
                        let _ = click_shell.update(app, |shell, cx| {
                            if shell.state.store.active_workspace().id != nav_ws {
                                return;
                            }
                            if nav_block.is_empty() {
                                shell.state.open_doc_in_active_pane(&nav_doc);
                                cx.notify();
                            } else {
                                let origin = shell
                                    .editor_host()
                                    .workspace_origins
                                    .get(&nav_ws)
                                    .cloned()
                                    .unwrap_or_else(playground::default_block_link_origin);
                                shell.open_block_link(
                                    playground::BlockLink {
                                        origin,
                                        workspace_id: nav_ws.clone(),
                                        doc_id: nav_doc.clone(),
                                        block_id: nav_block.clone(),
                                    },
                                    cx,
                                );
                            }
                        });
                    }),
            );
        }
        section = section.child(previews);
    }
    section
}
