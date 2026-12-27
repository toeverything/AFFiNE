//! `Docs` mode (`SelectPage`): pick the documents of the allow list from a searchable list.

use affine_i18n::Key;
use ui::{
    App, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, px,
};
use ui_kit::VirtualList;

use super::button;
use super::{
    BAR_HEIGHT, EditorCx, FOOTER_HEIGHT, ROW_HEIGHT, TAB_ROW_HEIGHT, action_buttons, doc_row,
    empty_state, mode_switch, virtual_rows,
};
use crate::{DesktopFlexExt as _, doc_store::DesktopDocStore, state::CollectionEditor};

/// The documents that the picker can show with the given search text.
pub(super) fn page_doc_ids(store: &DesktopDocStore, search: &str) -> Vec<String> {
    let search = search.trim().to_lowercase();
    store
        .views()
        .explorer
        .iter()
        .filter_map(|id| store.get_doc(id).map(|entry| &entry.meta))
        .filter(|doc| search.is_empty() || doc.title.to_lowercase().contains(&search))
        .map(|doc| doc.id.clone())
        .collect()
}

pub(super) fn render(
    editor: &CollectionEditor,
    store: &DesktopDocStore,
    ids: &[String],
    ecx: &EditorCx,
    height: f32,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let palette = ecx.palette;
    let search = ecx.field(
        ("desktop.collection_editor.search", None, 0),
        Key::ShellWorkbenchSearchDocPlaceholder.t(ecx.locale),
        &editor.search,
        20.0,
        window,
        app,
        |editor, text| editor.search = text.to_owned(),
    );
    let list_height = (height - BAR_HEIGHT - FOOTER_HEIGHT - TAB_ROW_HEIGHT).max(0.0);
    let list = if ids.is_empty() {
        let tip = (!editor.search.trim().is_empty()).then(|| {
            format!(
                "{} {}",
                Key::ShellWorkbenchNoResults.t(ecx.locale),
                editor.search.trim()
            )
        });
        empty_state(
            ui::snap_id!("desktop.collection_editor.empty"),
            Key::ShellWorkbenchEmptyValue.t(ecx.locale),
            tip,
            palette,
        )
        .into_any_element()
    } else {
        let selected = &editor.value.allow_list;
        virtual_rows(
            (
                "desktop.collection_editor.list",
                ui::snap_id!("desktop.collection_editor.list"),
            ),
            VirtualList::fixed(ids.len(), ROW_HEIGHT),
            list_height,
            (&ecx.view, false),
            app,
            |index| {
                let id = &ids[index];
                let Some(entry) = store.get_doc(id) else {
                    return div().h(px(ROW_HEIGHT)).into_any_element();
                };
                let checked = selected.contains(id);
                let (ecx, id) = (ecx.clone(), id.clone());
                let custom_icon = store.doc_icon(&entry.meta.id);
                doc_row(&entry.meta, custom_icon.as_ref(), Some(checked), &ecx)
                    .snapshot(
                        ui::snap_id!("desktop.collection_editor.doc.{id}"),
                        Some(ui::snap_id!("desktop.collection_editor")),
                    )
                    .snapshot_focused(checked)
                    .cursor_pointer()
                    .on_click(move |_, _, app| ecx.edit(app, |editor| editor.toggle_doc(&id)))
                    .into_any_element()
            },
        )
        .into_any_element()
    };
    let count = editor.value.allow_list.len().to_string();
    let clear = ecx.clone();
    div()
        .flex()
        .flex_col()
        .size_full()
        .child(
            div()
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .min_h(px(BAR_HEIGHT))
                .px(px(16.0))
                .border_b_1()
                .border_color(palette.border)
                .child(div().flex_1().min_w_0().child(search)),
        )
        .child(
            div()
                .flex()
                .flex_1()
                .flex_col()
                .min_h_0()
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .flex_shrink(0.0)
                        .items_center()
                        .justify_between()
                        .h(px(TAB_ROW_HEIGHT))
                        .pt(px(8.0))
                        .px(px(16.0))
                        .child(mode_switch(false, ecx)),
                )
                .child(list),
        )
        .child(
            div()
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
                        .items_center()
                        .gap(px(18.0))
                        .text_size(px(12.0))
                        .font_weight(ui::FontWeight::MEDIUM)
                        .child(
                            div()
                                .snapshot(
                                    ui::snap_id!("desktop.collection_editor.selected"),
                                    Some(ui::snap_id!("desktop.collection_editor")),
                                )
                                .snapshot_text(count.clone())
                                .flex()
                                .gap(px(7.0))
                                .child(Key::ShellWorkbenchSelected.t(ecx.locale))
                                .child(div().text_color(palette.accent).child(count)),
                        )
                        .child(
                            button(
                                "desktop.collection_editor.clear",
                                Key::ShellWorkbenchClearSelection.t(ecx.locale),
                                palette,
                                true,
                            )
                            .snapshot(
                                ui::snap_id!("desktop.collection_editor.clear"),
                                Some(ui::snap_id!("desktop.collection_editor")),
                            )
                            .on_click(move |_, _, app| {
                                clear.edit(app, |editor| editor.value.allow_list.clear())
                            }),
                        ),
                )
                .child(action_buttons(editor, ecx)),
        )
}
