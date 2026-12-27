//! Result row and section header construction for the Quick Search modal.

use std::rc::Rc;

use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    AnyElement, ElementId, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, svg,
};

use super::{
    QuickSearchItem, QuickSearchSnapshot, RESULT_ROW, SECTION_HEADER, ShellCommand,
    modal_helpers::{
        Leading, RowTrailing, command_icon, hashed_id, highlighted, highlighted_snippet,
        resolve_tag_dot_color, search_doc_icon, updated_time,
    },
};
use crate::{
    COLLECTION_ICON_SVG, DesktopAppState, DesktopFlexExt, DesktopPalette,
    workbench::DesktopShellView,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn build_result_rows(
    shell: &ui::Entity<DesktopShellView>,
    shell_view: &DesktopShellView,
    state: &DesktopAppState,
    snap: &QuickSearchSnapshot,
    items: &Rc<[QuickSearchItem]>,
    ends: &Rc<[f32]>,
    first: usize,
    scroll_y: f32,
    viewport_end: f32,
    height: f32,
    selected: usize,
    needle: &str,
    palette: DesktopPalette,
    selected_bg: Hsla,
    keycap_bg: Hsla,
    is_mac: bool,
    accepts_input: bool,
) -> Vec<(f32, f32, AnyElement)> {
    let locale = state.locale();
    let timestamp = |ms| updated_time(ms, &shell_view.local_zone, locale);
    let store = &state.store;
    let mode = state.theme;
    let (raw_query, tag_filter_mode) = (snap.query.as_str(), snap.tag_filter_mode);
    let query = raw_query.trim();
    let mut rows = Vec::new();
    for (index, item) in items.iter().enumerate().skip(first) {
        let Some(&end) = ends.get(index) else {
            break;
        };
        let offset = end - RESULT_ROW;
        let group_top = if index == 0 { 0.0 } else { ends[index - 1] };
        if group_top >= viewport_end {
            break;
        }
        if group_top < offset && offset > scroll_y {
            rows.push((
                group_top,
                offset,
                div()
                    .h(px(SECTION_HEADER))
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_muted)
                    .child(item.group().label(locale, raw_query, tag_filter_mode))
                    .into_any_element(),
            ));
        }
        if offset >= viewport_end {
            break;
        }
        let doc_title = |title: &str| {
            if title.is_empty() {
                Key::ShellWorkbenchUntitled.t(locale)
            } else {
                title
            }
            .to_owned()
        };
        let (id, snapshot, leading, title, subtitle, trailing) = match item {
            QuickSearchItem::Doc {
                doc_id,
                title,
                summary,
                ..
            } => (
                hashed_id("quick-search-document", doc_id),
                ui::snap_id!("desktop.qs.doc.{doc_id}"),
                Leading::Svg(search_doc_icon(state, doc_id)),
                doc_title(title),
                if query.is_empty() {
                    String::new()
                } else {
                    summary.clone()
                },
                RowTrailing::Timestamp(
                    store
                        .get_doc(doc_id)
                        .map(|entry| timestamp(entry.meta.updated_at_ms))
                        .unwrap_or_default(),
                ),
            ),
            QuickSearchItem::Block {
                hit,
                title,
                updated_at_ms,
                ..
            } => (
                hashed_id("quick-search-block", (&hit.doc_id, &hit.block_id)),
                ui::snap_id!("desktop.qs.block.{}.{}", hit.doc_id, hit.block_id),
                Leading::Svg(search_doc_icon(state, &hit.doc_id)),
                doc_title(title),
                String::new(),
                RowTrailing::Timestamp(timestamp(*updated_at_ms)),
            ),
            QuickSearchItem::Collection {
                collection_id,
                name,
                ..
            } => (
                ElementId::from(("quick-search-collection", index)),
                ui::snap_id!("desktop.qs.collection.{collection_id}"),
                Leading::Svg(COLLECTION_ICON_SVG),
                name.clone(),
                String::new(),
                RowTrailing::Empty,
            ),
            QuickSearchItem::Tag { tag_name, .. } => (
                ElementId::from(("quick-search-tag", index)),
                ui::snap_id!("desktop.qs.tag.{tag_name}"),
                Leading::TagDot(resolve_tag_dot_color(tag_name, store, mode)),
                store.tag_label(tag_name),
                String::new(),
                RowTrailing::Empty,
            ),
            QuickSearchItem::ShellCommand(command) => (
                ElementId::from(("quick-search-command", index)),
                ui::snap_id!("desktop.qs.cmd.{index}"),
                Leading::Svg(ui_tokens::icons::ARROW_RIGHT_BIG.svg.as_bytes()),
                command.label(locale).into(),
                String::new(),
                if matches!(command, ShellCommand::Settings) {
                    RowTrailing::Keycaps("$mod+,", is_mac)
                } else {
                    RowTrailing::Empty
                },
            ),
            QuickSearchItem::Command(cmd) => (
                ElementId::from(("quick-search-command", index)),
                ui::snap_id!("desktop.qs.cmd.{index}"),
                Leading::Svg(command_icon(*cmd)),
                cmd.label(locale, snap.labels).into_owned(),
                String::new(),
                if cmd.shortcut().is_empty() {
                    RowTrailing::Empty
                } else {
                    RowTrailing::Keycaps(cmd.shortcut(), is_mac)
                },
            ),
            QuickSearchItem::Create(mode) => {
                let edgeless = *mode == DocMode::Edgeless;
                (
                    ElementId::from(("quick-search-command", index)),
                    ui::snap_id!("desktop.qs.cmd.{index}"),
                    Leading::Svg(if edgeless {
                        ui_tokens::icons::NEW_XXX_EDGELESS.svg.as_bytes()
                    } else {
                        ui_tokens::icons::NEW_XXX_PAGE.svg.as_bytes()
                    }),
                    crate::locale_format::create_new_doc_as(locale, query, edgeless),
                    String::new(),
                    RowTrailing::Empty,
                )
            }
        };
        let raw_cmd_title = matches!(
            item,
            QuickSearchItem::Command(_)
                | QuickSearchItem::ShellCommand(_)
                | QuickSearchItem::Create(_)
        )
        .then(|| title.clone());
        // `0.27.5` marks no match in the rows that create a document.
        let title = highlighted(
            title,
            if matches!(item, QuickSearchItem::Create(_)) {
                ""
            } else {
                needle
            },
            palette,
        );
        let subtitle = (!subtitle.is_empty()).then(|| highlighted(subtitle, needle, palette));
        let subtitle = match item {
            QuickSearchItem::Block { hit, .. } => Some(highlighted_snippet(&hit.snippet, palette)),
            _ => subtitle,
        };
        let leading: AnyElement = match leading {
            Leading::Svg(icon) => svg()
                .data(icon)
                .size(px(20.0))
                .mr(px(4.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary)
                .into_any_element(),
            Leading::TagDot(rgb) => div()
                .size(px(20.0))
                .mr(px(4.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(8.0))
                        .flex_shrink(0.0)
                        .rounded(px(4.0))
                        .bg(ui::rgb(rgb & 0x00ff_ffff)),
                )
                .into_any_element(),
        };
        let mut row = div()
            .id(id)
            .snapshot(snapshot, Some(ui::snap_id!("desktop.qs.modal")))
            .w_full()
            .h(px(RESULT_ROW))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .px(px(12.0))
            .gap(px(12.0))
            .rounded(px(4.0))
            .bg(if index == selected {
                selected_bg
            } else {
                ui::transparent_black()
            });
        if let Some(cmd_text) = raw_cmd_title {
            row = row.snapshot_text(cmd_text);
        }
        if accepts_input {
            let hover_shell = shell.clone();
            let shell = shell.clone();
            let click_items = Rc::clone(&items);
            let generation = snap.generation;
            row = row
                .cursor_pointer()
                .on_mouse_move(move |event, _, app| {
                    hover_shell.update(app, |shell, cx| {
                        let qs = &mut shell.state.quick_search;
                        if qs.open
                            && qs.block_query.generation == generation
                            && qs.last_pointer_pos != Some(event.position)
                        {
                            qs.last_pointer_pos = Some(event.position);
                            if qs.selected_index != index {
                                qs.block_query.selection_moved = true;
                                qs.selected_index = index;
                                cx.notify();
                            }
                        }
                    });
                })
                .on_click(move |event, window, app| {
                    if let Some(item) = click_items.get(index).cloned() {
                        shell.update(app, |shell, cx| {
                            let qs = &shell.state.quick_search;
                            if qs.open && qs.block_query.generation == generation {
                                shell.submit_search_item(item, event.modifiers(), window, cx);
                            }
                        });
                    }
                });
        }
        rows.push((
            offset,
            end,
            row.child(leading)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(14.0))
                                .line_height(px(20.0))
                                .text_color(palette.text_primary)
                                .text_ellipsis()
                                .child(title),
                        )
                        .children(subtitle.map(|text| {
                            div()
                                .text_size(px(12.0))
                                .line_height(px(16.0))
                                .text_color(palette.text_secondary)
                                .text_ellipsis()
                                .child(text)
                        })),
                )
                .children(trailing.into_element(keycap_bg, palette))
                .into_any_element(),
        ));
    }

    if ends.is_empty() && height > 0.0 {
        rows.push((
            0.0,
            RESULT_ROW,
            div()
                .h(px(RESULT_ROW))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .px(px(12.0))
                .text_size(px(14.0))
                .text_color(palette.text_secondary)
                .child(Key::ShellWorkbenchQsNoMatches.t(locale))
                .into_any_element(),
        ));
    }

    rows
}
