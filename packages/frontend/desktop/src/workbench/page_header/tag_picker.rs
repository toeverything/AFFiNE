//! Lightweight inline Tag Picker popover for the Page Header.

use ui::{
    AnyElement, Context, ElementId, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, svg,
};
use ui_tokens::icons;

use super::{
    PageHeaderOverlay,
    icon_picker::{PickerResults, handle_picker_key, picker_search_bar},
};
use crate::{DesktopFlexExt, DesktopPalette, theme_tokens_for, workbench::DesktopShellView};

const PICKER_WIDTH: f32 = 240.0;
const PICKER_MAX_HEIGHT: f32 = 240.0;

pub(super) fn render(
    shell: &DesktopShellView,
    overlay: &PageHeaderOverlay,
    (vp_w, vp_h): (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let search = overlay.search.read(cx);
    let query = search.buffer.display_text();
    let selected = search.selected;
    let (tags, exact_match) = matching_tags(shell, &query);
    let trimmed = query.trim();
    let create = !trimmed.is_empty() && exact_match.is_none();
    let results = PickerResults {
        count: tags.len() + usize::from(create),
        columns: 1,
        row_height: 28.0,
        gap: 2.0,
        max_height: PICKER_MAX_HEIGHT - 52.0,
    };
    let doc = shell.state.store.get_doc(&overlay.doc_id);
    let theme = theme_tokens_for(shell.state.theme);
    let views = shell.state.store.views();

    let left = overlay
        .anchor_x
        .clamp(8.0, (vp_w - PICKER_WIDTH - 8.0).max(8.0));
    let top = overlay
        .anchor_y
        .clamp(8.0, (vp_h - PICKER_MAX_HEIGHT - 8.0).max(8.0));

    let locale = crate::i18n::Locale::parse(&shell.state.display_language);
    let copy = crate::i18n::page_header_for(locale);

    let search_bar = picker_search_bar(
        &overlay.search,
        (
            "page_header.tag_picker.search",
            ui::snap_id!("desktop.page_header.tag_picker.search"),
            "desktop.page_header.tag_picker",
        ),
        copy.search_or_create_tag,
        icons::TAG.svg,
        28.0,
        palette,
        cx,
    );

    let list = results.viewport(
        &overlay.search,
        "page_header.tag_picker.results",
        ui::snap_id!("desktop.page_header.tag_picker.results"),
        cx,
        |rows| {
            let mut list = div().flex().flex_col().gap(px(results.gap));
            for (index, tag_id) in tags.iter().enumerate().take(rows.end).skip(rows.start) {
                let label = views.tag_label(tag_id).to_owned();
                let Some(tag) = views.tag(tag_id) else {
                    continue;
                };
                let attached = doc.is_some_and(|entry| entry.meta.tags.contains(tag_id));
                let color_rgb = tag.color(theme);
                let pane_id = overlay.pane_id;
                let tab_id = overlay.tab_id;
                let doc_id = overlay.doc_id.clone();
                let tid = tag_id.clone();
                list = list.child(
                    div()
                        .id((
                            ElementId::from("page_header.tag_picker.item"),
                            SharedString::from(tag_id.clone()),
                        ))
                        .snapshot(
                            ui::snap_id!("desktop.page_header.tag_picker.item.{tag_id}"),
                            Some("desktop.page_header.tag_picker"),
                        )
                        .h(px(results.row_height))
                        .flex_shrink(0.0)
                        .px(px(8.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .bg(if selected == Some(index) {
                            palette.bg_active
                        } else {
                            ui::transparent_black()
                        })
                        .hover(move |s| s.bg(palette.bg_hover))
                        .text_size(px(12.0))
                        .text_color(palette.text_primary)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .min_w_0()
                                .child(
                                    div()
                                        .size(px(7.0))
                                        .rounded(px(3.5))
                                        .flex_shrink(0.0)
                                        .bg(ui::rgb(color_rgb)),
                                )
                                .child(div().truncate().child(label)),
                        )
                        .children(attached.then(|| {
                            svg()
                                .data(icons::DONE.svg.as_bytes())
                                .size(px(14.0))
                                .flex_shrink(0.0)
                                .text_color(palette.accent)
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.is_pane_readonly(pane_id, tab_id, &doc_id) {
                                this.close_page_header_overlay(window, cx);
                                return;
                            }
                            if this.toggle_doc_tag(&doc_id, &tid) {
                                this.flush_persistence();
                                cx.notify();
                            }
                        })),
                );
            }

            if create && rows.contains(&tags.len()) {
                let pane_id = overlay.pane_id;
                let tab_id = overlay.tab_id;
                let doc_id = overlay.doc_id.clone();
                let name = trimmed.to_owned();
                list = list.child(
                    div()
                        .id("page_header.tag_picker.create")
                        .snapshot(
                            ui::snap_id!("desktop.page_header.tag_picker.create"),
                            Some("desktop.page_header.tag_picker"),
                        )
                        .h(px(results.row_height))
                        .flex_shrink(0.0)
                        .px(px(8.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .bg(if selected == Some(tags.len()) {
                            palette.bg_active
                        } else {
                            ui::transparent_black()
                        })
                        .hover(move |s| s.bg(palette.bg_hover))
                        .text_size(px(12.0))
                        .text_color(palette.accent)
                        .child(crate::i18n::page_header_create_tag(locale, trimmed))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !this.is_pane_readonly(pane_id, tab_id, &doc_id)
                                && this.create_and_attach_doc_tag(&doc_id, &name)
                            {
                                this.flush_persistence();
                            }
                            this.close_page_header_overlay(window, cx);
                        })),
                );
            }

            list
        },
    );
    let card = div()
        .id("page_header.tag_picker")
        .snapshot(
            ui::snap_id!("desktop.page_header.tag_picker"),
            Some("desktop.shell.root"),
        )
        .track_focus(&shell.page_header_focus)
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(PICKER_WIDTH))
        .p(px(8.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(
            shell.state.theme,
            "--affine-popover-shadow",
        ))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .occlude()
        .on_key_down(cx.listener(move |this, event, window, cx| {
            handle_picker_key(
                this,
                results,
                event,
                window,
                cx,
                |this, selected, window, cx| {
                    let Some(overlay) = this.page_header_overlay.as_ref() else {
                        return;
                    };
                    let query = overlay.search.read(cx).buffer.text().trim().to_owned();
                    let (tags, exact_match) = matching_tags(this, &query);
                    let create = !query.is_empty() && exact_match.is_none();
                    let doc = overlay.doc_id.clone();
                    let read_only = this.is_pane_readonly(overlay.pane_id, overlay.tab_id, &doc);
                    let tag = match selected {
                        Some(index) => tags.get(index),
                        None => exact_match.as_ref(),
                    };
                    let changed = !read_only
                        && match tag {
                            Some(id) => this.toggle_doc_tag(&doc, id),
                            None if create => this.create_and_attach_doc_tag(&doc, &query),
                            None => return,
                        };
                    if changed {
                        this.flush_persistence();
                    }
                    this.close_page_header_overlay(window, cx);
                },
            );
        }))
        .child(search_bar)
        .child(list);

    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .id("desktop.page_header.tag_picker.dismiss")
                .absolute()
                .inset_0()
                .occlude()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_page_header_overlay(window, cx);
                })),
        )
        .child(card)
        .into_any_element()
}

fn matching_tags(shell: &DesktopShellView, query: &str) -> (Vec<String>, Option<String>) {
    let needle = query.trim().to_lowercase();
    let views = shell.state.store.views();
    let mut exact = None;
    let mut matched = Vec::new();
    for tag in &views.tags {
        let name = tag.definition.name.to_lowercase();
        if name == needle && exact.is_none() {
            exact = Some(tag.definition.id.clone());
        }
        if name.contains(&needle) {
            matched.push(tag.definition.id.clone());
        }
    }
    (matched, exact)
}
