//! Per-pane content renderer: mounts real interactive `Entity<PlaygroundView>` for
//! live Page / Edgeless editing, and scrollable list/Trash views for secondary routes.

use std::sync::Arc;

use ui::{
    AnyElement, App, Context, Entity, IntoElement, ParentElement, RenderOnce, Styled, ViewElement,
    Window, div, px,
};
use ui_tokens::ThemeMode;

use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::DesktopDocStore,
    editor_host::{DesktopEditorHost, reference_pointer_listeners},
    split_view::{DesktopRoute, DocViewMode, PaneState},
    views_extra::{
        TRASH_FOOTER_HEIGHT, render_doc_list_view, render_journals, render_outline_rail,
        render_trash_footer, render_trash_view,
    },
    workbench::DesktopShellView,
};

/// Render the body of one workbench pane (live interactive `Entity<PlaygroundView>` or scrollable list).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_pane_content(
    pane: &mut PaneState,
    pane_idx: usize,
    store: &mut DesktopDocStore,
    editor_host: &mut DesktopEditorHost,
    theme: ThemeMode,
    palette: DesktopPalette,
    origin_x: f32,
    origin_y: f32,
    pane_width: f32,
    pane_height: f32,
    show_outline_rail: bool,
    pane_readonly: bool,
    page_header: Option<(AnyElement, f32)>,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let scroll_y = pane.scroll_y;
    match pane.active_route().clone() {
        DesktopRoute::Doc(doc_id) => {
            let trashed = store
                .get_doc(&doc_id)
                .is_some_and(|entry| entry.meta.trashed);
            let body_height = if trashed {
                (pane_height - TRASH_FOOTER_HEIGHT).max(0.0)
            } else {
                pane_height
            };
            let (page_header_el, page_header_h) =
                page_header.map_or((None, 0.0), |(el, h)| (Some(el), h));
            let header_flow_h = if page_header_h > crate::workbench::page_header::INLINE_SLOT_HEIGHT
            {
                page_header_h
            } else {
                0.0
            };
            let editor_height = (body_height - header_flow_h).max(0.0);
            let Some(entity) = editor_host.ensure_pane_editor(
                pane.id,
                &doc_id,
                pane.active_mode(),
                theme,
                origin_x,
                origin_y + header_flow_h,
                pane_width,
                editor_height,
                store,
                cx,
            ) else {
                let is_loading = store.get_doc(&doc_id).is_some_and(|e| e.is_loading());
                return ViewElement::new(PaneStatusMessage {
                    is_loading,
                    palette,
                    shell: cx.entity(),
                })
                .into_any_element();
            };

            let effective_full_width = store.effective_page_full_width(&doc_id);
            let (readonly_changed, width_changed) = {
                let editor = entity.read(cx);
                (
                    editor.page_readonly() != pane_readonly
                        || editor.edgeless_readonly() != pane_readonly,
                    editor.is_current_page_full_width() != effective_full_width,
                )
            };
            if readonly_changed || width_changed {
                entity.update(cx, |editor, cx| {
                    if readonly_changed {
                        editor.set_readonly_immediate(pane_readonly, cx);
                    }
                    if width_changed {
                        editor.set_page_full_width(doc_id.as_str(), effective_full_width);
                        cx.notify();
                    }
                });
            }

            let outline_rail = (show_outline_rail && pane.active_mode() == DocViewMode::Page)
                .then(|| {
                    render_outline_rail(
                        pane.id,
                        &doc_id,
                        store,
                        pane_width,
                        body_height,
                        palette,
                        cx,
                    )
                })
                .flatten();
            let scroll_offset = entity.read(cx).scroll_offset().max(0.0);
            let (flow_header, overlay_header) = match page_header_el {
                Some(el) if header_flow_h > 0.0 => (Some(el), None),
                Some(el) if scroll_offset < crate::workbench::page_header::INLINE_SLOT_HEIGHT => (
                    None,
                    Some(
                        div()
                            .absolute()
                            .top(px(-scroll_offset))
                            .left_0()
                            .w_full()
                            .child(el),
                    ),
                ),
                _ => (None, None),
            };
            div()
                .relative()
                .flex()
                .flex_col()
                .w(px(pane_width))
                .h(px(pane_height))
                .overflow_hidden()
                .bg(palette.bg_canvas)
                .children(flow_header)
                .child(
                    reference_pointer_listeners(
                        div().w_full().h(px(editor_height)).flex_shrink(0.0),
                        entity.clone(),
                        Some(pane.id),
                        cx.weak_entity(),
                        editor_host.reference_middle_press.clone(),
                    )
                    .child(entity),
                )
                .children(overlay_header)
                .children(outline_rail)
                .children(trashed.then(|| render_trash_footer(pane_idx, &doc_id, palette, cx)))
                .into_any_element()
        }
        DesktopRoute::AllDocs => render_doc_list_view(
            pane_idx,
            "All Docs",
            "All active collaborative documents in this workspace.",
            Arc::clone(&store.views().visible),
            pane_width,
            palette,
            cx,
        )
        .into_any_element(),
        DesktopRoute::Journals => render_journals(pane_idx, palette, cx).into_any_element(),
        DesktopRoute::Collection(col_id) => {
            let name = store
                .collections
                .iter()
                .find(|c| c.id == col_id)
                .map(|c| c.name.as_str())
                .unwrap_or("Collection");
            render_doc_list_view(
                pane_idx,
                name,
                "Smart collection filtered dynamically by rules.",
                store.collection_doc_ids(&col_id),
                pane_width,
                palette,
                cx,
            )
            .into_any_element()
        }
        DesktopRoute::Tag(tag) => {
            let views = store.views();
            let ids = views
                .tag(&tag)
                .map_or_else(Arc::default, |tag| tag.explorer_ids());
            render_doc_list_view(
                pane_idx,
                views.tag_label(&tag),
                "Documents carrying this workspace tag.",
                ids,
                pane_width,
                palette,
                cx,
            )
            .into_any_element()
        }
        DesktopRoute::Trash => {
            render_trash_view(pane_idx, store, scroll_y, palette, cx).into_any_element()
        }
    }
}

struct PaneStatusMessage {
    is_loading: bool,
    palette: DesktopPalette,
    shell: Entity<DesktopShellView>,
}

impl RenderOnce for PaneStatusMessage {
    fn render(self, _: &mut Window, app: &mut App) -> impl IntoElement {
        let t = crate::i18n::workbench(&self.shell.read(app).state.display_language);
        let msg = if self.is_loading {
            t.loading_doc
        } else {
            t.doc_not_found
        };
        div()
            .flex()
            .items_center()
            .justify_center()
            .w_full()
            .h_full()
            .text_size(px(14.0))
            .text_color(self.palette.text_muted)
            .child(msg)
    }
}
