//! Per-pane content renderer: mounts real interactive `Entity<PlaygroundView>` for
//! live Page / Edgeless editing, and scrollable list/Trash views for secondary routes.

use std::{cell::Cell, rc::Rc, sync::Arc};

use affine_i18n::Key;
use ui::{
    AnyElement, AnyView, App, Bounds, Context, Entity, IntoElement, ParentElement, Pixels,
    RenderOnce, StyleRefinement, Styled, ViewElement, Window, canvas, div, px,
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
    workbench::{DesktopShellView, page_header::PanePageHeader},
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
    (pane_width, view_picker): (f32, bool),
    pane_height: f32,
    show_outline_rail: bool,
    page_header: PanePageHeader,
    contributed_view: Option<AnyView>,
    window: &mut Window,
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
            let PanePageHeader {
                readonly,
                above_title,
                title,
                below_title,
                page_footer,
            } = page_header;
            let Some(entity) = editor_host.ensure_pane_editor(
                pane.id,
                &doc_id,
                pane.active_mode(),
                theme,
                readonly,
                origin_x,
                origin_y,
                pane_width,
                body_height,
                store,
                cx,
            ) else {
                // The read of the local database takes a frame or two: no text flashes for it. The
                // canvas holds no editor, so nothing can edit the page before it is there.
                #[cfg(not(target_family = "wasm"))]
                if store.is_reading_stored_doc(&doc_id) {
                    return div().size_full().bg(palette.bg_canvas).into_any_element();
                }
                let is_loading = store.get_doc(&doc_id).is_some_and(|e| e.is_loading());
                return ViewElement::new(PaneStatusMessage {
                    is_loading,
                    palette,
                    shell: cx.entity(),
                })
                .into_any_element();
            };

            let effective_full_width = store.effective_page_full_width(&doc_id);
            editor_host.sync_page_slots(
                Some(pane.id),
                doc_id.as_str(),
                above_title,
                title,
                below_title,
                page_footer,
                effective_full_width,
                window,
                cx,
            );

            let outline_rail = (show_outline_rail && pane.active_mode() == DocViewMode::Page)
                .then(|| {
                    let slot = editor_host.outline_rail(pane.id)?;
                    render_outline_rail(pane.id, &doc_id, store, pane_width, body_height, slot, cx)
                })
                .flatten();
            div()
                .relative()
                .flex()
                .flex_col()
                .w(px(pane_width))
                .h(px(pane_height))
                .overflow_hidden()
                .bg(palette.bg_canvas)
                .child(
                    reference_pointer_listeners(
                        div()
                            .relative()
                            .w_full()
                            .h(px(body_height))
                            .flex_shrink(0.0),
                        entity.clone(),
                        Some(pane.id),
                        cx.weak_entity(),
                        editor_host.reference_middle_press.clone(),
                    )
                    .children(editor_host.embedded_rect_probe(Some(pane.id)))
                    .child(entity.cached(StyleRefinement::default().size_full())),
                )
                .children(outline_rail)
                .children(trashed.then(|| render_trash_footer(pane_idx, &doc_id, palette, cx)))
                .into_any_element()
        }
        DesktopRoute::AllDocs => render_doc_list_view(
            pane_idx,
            "All Docs",
            view_picker,
            Arc::clone(&store.views().explorer),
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
                view_picker,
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
                view_picker,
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
        DesktopRoute::Contributed(_) => match contributed_view {
            Some(view) => div()
                .w(px(pane_width))
                .h(px(pane_height))
                .overflow_hidden()
                .bg(palette.bg_canvas)
                .child(view)
                .into_any_element(),
            None => render_doc_list_view(
                pane_idx,
                "All Docs",
                view_picker,
                Arc::clone(&store.views().explorer),
                pane_width,
                palette,
                cx,
            )
            .into_any_element(),
        },
    }
}

pub(crate) type EmbeddedRect = Rc<Cell<Option<Bounds<Pixels>>>>;

/// Record host geometry during prepaint before the cached editor prepaints so layout changes
/// apply on the same frame while steady shell repaints reuse the cached editor subtree.
pub(crate) fn embedded_rect_probe(
    editor: Entity<playground::PlaygroundView>,
    previous: Option<EmbeddedRect>,
) -> AnyElement {
    canvas(
        move |bounds, _, cx| {
            if let Some(previous) = &previous
                && previous.replace(Some(bounds)) == Some(bounds)
            {
                return;
            }
            editor.update(cx, |view, _| {
                view.set_embedded_rect(
                    bounds.origin.x.into(),
                    bounds.origin.y.into(),
                    bounds.size.width.into(),
                    bounds.size.height.into(),
                );
            });
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

struct PaneStatusMessage {
    is_loading: bool,
    palette: DesktopPalette,
    shell: Entity<DesktopShellView>,
}

impl RenderOnce for PaneStatusMessage {
    fn render(self, _: &mut Window, app: &mut App) -> impl IntoElement {
        let locale = self.shell.read(app).state.locale();
        let msg = if self.is_loading {
            Key::ShellWorkbenchLoadingDoc.t(locale)
        } else {
            Key::ShellWorkbenchDocNotFound.t(locale)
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
