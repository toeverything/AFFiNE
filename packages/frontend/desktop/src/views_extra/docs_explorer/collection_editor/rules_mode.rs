//! `Rules` mode (`RulesMode`): the filters and the allow list at the start, and the documents
//! that they hold at the end.

use affine_i18n::Key;
use ui::{
    AnyElement, App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px, svg,
};
use ui_kit::VirtualList;
use ui_tokens::icons;

use super::{
    BAR_HEIGHT, EditorCx, FOOTER_HEIGHT, ROW_HEIGHT, TAB_ROW_HEIGHT, action_buttons, doc_row,
    empty_state, filters, mode_switch, virtual_rows_with_leading,
};
use super::{button, button_with_fill};
use crate::{DesktopFlexExt as _, doc_store::DesktopDocStore, state::CollectionEditor};

/// The height of the empty state in the preview (`RulesEmpty`).
pub(super) const EMPTY_HEIGHT: f32 = 300.0;

/// Returns the dialog body and the open menu.
pub(super) fn render(
    editor: &CollectionEditor,
    store: &DesktopDocStore,
    filtered: &[String],
    ecx: &EditorCx,
    (width, height): (f32, f32),
    window: &mut Window,
    app: &mut App,
) -> (Div, Option<AnyElement>) {
    let palette = ecx.palette;
    let menu = filters::render_menu(&editor.value.filters, store, &ecx.filters, window, app);
    let tips = div()
        .snapshot(
            ui::snap_id!("desktop.collection_editor.rules.tips"),
            Some(ui::snap_id!("desktop.collection_editor")),
        )
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .gap(px(5.0))
        .min_h(px(BAR_HEIGHT))
        .px(px(24.0))
        .border_b_1()
        .border_color(palette.border)
        .overflow_hidden()
        .text_size(px(20.0))
        .line_height(px(24.0))
        .text_color(palette.text_secondary)
        .child(
            div()
                .min_w_0()
                .truncate()
                .child(Key::CollabSurfacesCollectionRulesTipsPrefix.t(ecx.locale)),
        )
        .child(
            div()
                .flex_shrink(0.0)
                .italic()
                .font_weight(FontWeight::EXTRA_BOLD)
                .text_color(palette.accent)
                .child(Key::CollabSurfacesCollectionRulesTipsHighlight.t(ecx.locale)),
        )
        .when(
            !Key::CollabSurfacesCollectionRulesTipsSuffix
                .t(ecx.locale)
                .is_empty(),
            |row| {
                row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(Key::CollabSurfacesCollectionRulesTipsSuffix.t(ecx.locale)),
                )
            },
        );
    let left = div()
        .flex()
        .flex_1()
        .flex_col()
        .min_w_0()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .h(px(TAB_ROW_HEIGHT))
                .pt(px(8.0))
                .px(px(16.0))
                .child(mode_switch(true, ecx)),
        )
        .child(super::vertical_scroll(
            ui::ElementId::Name(
                format!("desktop.collection_editor.rules.scroll.{}", ecx.session).into(),
            ),
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .pt(px(12.0))
                .px(px(16.0))
                .pb(px(16.0))
                .child(filters::render(
                    &editor.value.filters,
                    editor.resets,
                    store,
                    &ecx.filters,
                    window,
                    app,
                ))
                .child(allow_list(editor, store, ecx)),
        ));
    let body_height = (height - BAR_HEIGHT - FOOTER_HEIGHT).max(0.0);
    let mut columns = div()
        .flex()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .child(left);
    if editor.preview {
        columns = columns.child(
            div()
                .flex()
                .flex_col()
                .flex_shrink(0.0)
                .w(px(width * 2.0 / 3.0))
                .border_start_1(window.layout_direction())
                .border_color(palette.border)
                .child(preview(editor, store, filtered, ecx, body_height, app)),
        );
    }
    let toggle_preview = ecx.clone();
    let reset = ecx.clone();
    let footer = div()
        .flex()
        .flex_shrink(0.0)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .py(px(20.0))
        .px(px(24.0))
        .border_t_1()
        .border_color(palette.border)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(
                    button_with_fill(
                        "desktop.collection_editor.preview",
                        Key::ShellWorkbenchPreview.t(ecx.locale),
                        palette,
                        true,
                        None,
                    )
                    .snapshot(
                        ui::snap_id!("desktop.collection_editor.preview"),
                        Some(ui::snap_id!("desktop.collection_editor")),
                    )
                    .snapshot_focused(editor.preview)
                    .border_1()
                    .border_color(palette.border)
                    .on_click(move |_, _, app| {
                        toggle_preview.edit(app, |editor| editor.preview = !editor.preview)
                    }),
                )
                .child(
                    button(
                        "desktop.collection_editor.reset",
                        Key::ShellWorkbenchReset.t(ecx.locale),
                        palette,
                        true,
                    )
                    .snapshot(
                        ui::snap_id!("desktop.collection_editor.reset"),
                        Some(ui::snap_id!("desktop.collection_editor")),
                    )
                    .on_click(move |_, _, app| {
                        reset.close_menu(app);
                        reset.edit(app, CollectionEditor::reset);
                    }),
                )
                .child(count_tips(
                    editor.value.allow_list.len(),
                    filtered.len(),
                    ecx,
                )),
        )
        .child(action_buttons(editor, ecx));
    (
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(tips)
            .child(columns)
            .child(footer),
        menu,
    )
}

/// `Selected <n>, filtered <m>`.
fn count_tips(selected: usize, filtered: usize, ecx: &EditorCx) -> impl IntoElement {
    let palette = ecx.palette;
    let summary = affine_i18n::shell_selection_filtered_counts(ecx.locale, &selected, &filtered);
    div()
        .snapshot(
            ui::snap_id!("desktop.collection_editor.count"),
            Some(ui::snap_id!("desktop.collection_editor")),
        )
        .snapshot_text(summary.clone())
        .flex()
        .items_center()
        .text_size(px(12.0))
        .line_height(px(20.0))
        .text_color(palette.text_secondary)
        .child(summary)
}

/// The `Selected docs` toggle and one `Doc is <title>` chip for each allowed document.
fn allow_list(editor: &CollectionEditor, store: &DesktopDocStore, ecx: &EditorCx) -> Div {
    let palette = ecx.palette;
    let ids = &editor.value.allow_list;
    let mut section = div().flex().flex_col().gap(px(8.0)).flex_shrink(0.0);
    if ids.is_empty() {
        return section;
    }
    let toggle = ecx.clone();
    section = section.child(
        div()
            .id("desktop.collection_editor.include.toggle")
            .snapshot(
                ui::snap_id!("desktop.collection_editor.include.toggle"),
                Some(ui::snap_id!("desktop.collection_editor")),
            )
            .snapshot_focused(editor.include_open)
            .flex()
            .items_center()
            .gap(px(10.0))
            .text_size(px(14.0))
            .line_height(px(22.0))
            .cursor_pointer()
            .child(
                svg()
                    .data(if editor.include_open {
                        icons::TOGGLE_DOWN.svg.as_bytes()
                    } else {
                        icons::TOGGLE_RIGHT.svg.as_bytes()
                    })
                    .size(px(20.0))
                    .text_color(palette.text_secondary),
            )
            .child(
                div()
                    .text_color(palette.text_secondary)
                    .child(Key::ShellWorkbenchSelectedDocs.t(ecx.locale)),
            )
            .on_click(move |_, _, app| {
                toggle.edit(app, |editor| editor.include_open = !editor.include_open)
            }),
    );
    if !editor.include_open {
        return section;
    }
    let mut chips = div().flex().flex_wrap().gap(px(8.0));
    for id in ids {
        let entry = store.get_doc(id);
        let edgeless = entry.is_some_and(|entry| {
            entry.meta.default_mode == affine_store::directory::DocMode::Edgeless
        });
        let trashed = entry.is_none_or(|entry| entry.meta.trashed);
        let title = entry
            .map(|entry| entry.meta.title.clone())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| Key::ShellWorkbenchUntitled.t(ecx.locale).into());
        let remove = ecx.clone();
        let removed = id.clone();
        chips = chips.child(
            super::max_width(div(), ui::relative(1.0))
                .snapshot(
                    ui::snap_id!("desktop.collection_editor.include.{id}"),
                    Some(ui::snap_id!("desktop.collection_editor")),
                )
                .snapshot_text(title.clone())
                .flex()
                .items_center()
                .gap(px(16.0))
                .overflow_hidden()
                .py(px(4.0))
                .px(px(8.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.border)
                .bg(palette.bg_canvas)
                .text_size(px(12.0))
                .line_height(px(20.0))
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            svg()
                                .data(if edgeless {
                                    crate::EDGELESS_ICON_SVG
                                } else {
                                    crate::DOC_ICON_SVG
                                })
                                .size(px(16.0))
                                .flex_shrink(0.0)
                                .text_color(palette.text_secondary),
                        )
                        .child(
                            div()
                                .flex_shrink(0.0)
                                .child(Key::ShellWorkbenchDocLabel.t(ecx.locale)),
                        )
                        .child(
                            div()
                                .flex_shrink(0.0)
                                .px(px(8.0))
                                .text_color(palette.text_secondary)
                                .child(Key::ShellWorkbenchIsLabel.t(ecx.locale)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .when(trashed, |title| title.text_color(palette.text_muted))
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .id(ui::ElementId::NamedInteger(
                            "collection-editor-include-remove".into(),
                            ui::hash(id),
                        ))
                        .snapshot(
                            ui::snap_id!("desktop.collection_editor.include.remove.{id}"),
                            Some(ui::snap_id!("desktop.collection_editor")),
                        )
                        .flex_shrink(0.0)
                        .cursor_pointer()
                        .child(
                            svg()
                                .data(icons::CLOSE.svg.as_bytes())
                                .size(px(14.0))
                                .text_color(palette.text_secondary),
                        )
                        .on_click(move |_, _, app| {
                            remove.edit(app, |editor| {
                                editor.value.allow_list.retain(|doc| doc != &removed)
                            })
                        }),
                ),
        );
    }
    section.child(chips)
}

/// The documents that the filters match, or the empty state, then the `Selected docs` header
/// and the allowed documents. The header has the height of a document row.
fn preview(
    editor: &CollectionEditor,
    store: &DesktopDocStore,
    filtered: &[String],
    ecx: &EditorCx,
    height: f32,
    app: &App,
) -> ui::Stateful<Div> {
    let palette = ecx.palette;
    let allowed = &editor.value.allow_list;
    let (head, leading_height) = if filtered.is_empty() {
        (1, EMPTY_HEIGHT)
    } else {
        (filtered.len(), 0.0)
    };
    let list = VirtualList::fixed(filtered.len() + 1 + allowed.len(), ROW_HEIGHT);
    let no_rules = editor.value.filters.is_empty();
    let doc = |id: &str| {
        store.get_doc(id).map_or_else(
            || div().h(px(ROW_HEIGHT)).into_any_element(),
            |entry| {
                let custom_icon = store.doc_icon(id);
                doc_row(&entry.meta, custom_icon.as_ref(), None, ecx)
                    .mx(px(12.0))
                    .into_any_element()
            },
        )
    };
    virtual_rows_with_leading(
        (
            "desktop.collection_editor.preview_list",
            ui::snap_id!("desktop.collection_editor.preview_list"),
        ),
        list,
        leading_height,
        height,
        (&ecx.view, true),
        app,
        |index| {
            if index > head {
                return doc(&allowed[index - head - 1]);
            }
            if index == head {
                return div()
                    .flex()
                    .items_center()
                    .h(px(ROW_HEIGHT))
                    .mx(px(12.0))
                    .px(px(8.0))
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(palette.border)
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .text_color(palette.text_secondary)
                    .child(Key::ShellWorkbenchSelectedDocs.t(ecx.locale))
                    .into_any_element();
            }
            if !filtered.is_empty() {
                return doc(&filtered[index]);
            }
            div()
                .flex()
                .h(px(EMPTY_HEIGHT))
                .child(if no_rules {
                    empty_state(
                        ui::snap_id!("desktop.collection_editor.preview.no_rules"),
                        Key::ShellLabelsNoRules.t(ecx.locale),
                        None,
                        palette,
                    )
                } else {
                    empty_state(
                        ui::snap_id!("desktop.collection_editor.preview.no_results"),
                        Key::ShellWorkbenchNoResults.t(ecx.locale),
                        None,
                        palette,
                    )
                })
                .into_any_element()
        },
    )
}
