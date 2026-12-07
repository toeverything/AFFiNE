//! Lightweight inline Tag Picker popover for the Page Header.

use ui::{
    AnyElement, Context, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_tokens::icons;

use super::{PageHeaderOverlay, PageHeaderOverlayKind};
use crate::{DesktopFlexExt, DesktopPalette, workbench::DesktopShellView};

const PICKER_WIDTH: f32 = 240.0;
const PICKER_MAX_HEIGHT: f32 = 240.0;

pub(super) fn render(
    shell: &DesktopShellView,
    overlay: &PageHeaderOverlay,
    query: &str,
    (vp_w, vp_h): (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let doc_tags: Vec<String> = shell
        .state
        .store
        .get_doc(&overlay.doc_id)
        .map(|entry| entry.meta.tags.clone())
        .unwrap_or_default();
    let trimmed = query.trim();
    let needle = trimmed.to_lowercase();

    let all_tags = shell.state.store.all_tags_with_counts();
    let views = shell.state.store.views();
    let mut exact_match = false;
    let mut filtered: Vec<(String, String, u32, bool)> = Vec::new();
    for (tag_id, color_rgb, _) in all_tags {
        let label = views.tag_label(&tag_id).to_owned();
        if !trimmed.is_empty() && label.eq_ignore_ascii_case(trimmed) {
            exact_match = true;
        }
        if needle.is_empty() || label.to_lowercase().contains(&needle) {
            let attached = doc_tags.iter().any(|t| t == &tag_id);
            filtered.push((tag_id, label, color_rgb, attached));
        }
    }

    let left = overlay
        .anchor_x
        .clamp(8.0, (vp_w - PICKER_WIDTH - 8.0).max(8.0));
    let top = overlay
        .anchor_y
        .clamp(8.0, (vp_h - PICKER_MAX_HEIGHT - 8.0).max(8.0));

    let search_bar = div()
        .id("desktop.page_header.tag_picker.search")
        .snapshot(
            "desktop.page_header.tag_picker.search",
            Some("desktop.page_header.tag_picker"),
        )
        .h(px(28.0))
        .px(px(8.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_canvas)
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(12.0))
        .child(
            svg()
                .data(icons::TAG.svg.as_bytes())
                .size(px(14.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(if query.is_empty() {
                    palette.text_muted
                } else {
                    palette.text_primary
                })
                .child(if query.is_empty() {
                    "Search or create tag…".to_owned()
                } else {
                    query.to_owned()
                }),
        );

    let mut list = div().flex().flex_col().gap(px(2.0)).overflow_hidden();
    for (tag_id, label, color_rgb, attached) in filtered.into_iter().take(6) {
        let pane_id = overlay.pane_id;
        let tab_id = overlay.tab_id;
        let doc_id = overlay.doc_id.clone();
        let tid = tag_id.clone();
        list = list.child(
            div()
                .id(SharedString::from(format!(
                    "desktop.page_header.tag_picker.item.{tag_id}"
                )))
                .snapshot(
                    ui::snap_id!("desktop.page_header.tag_picker.item.{tag_id}"),
                    Some("desktop.page_header.tag_picker"),
                )
                .h(px(28.0))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .cursor_pointer()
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

    if !trimmed.is_empty() && !exact_match {
        let pane_id = overlay.pane_id;
        let tab_id = overlay.tab_id;
        let doc_id = overlay.doc_id.clone();
        let name = trimmed.to_owned();
        list = list.child(
            div()
                .id("desktop.page_header.tag_picker.create")
                .snapshot(
                    "desktop.page_header.tag_picker.create",
                    Some("desktop.page_header.tag_picker"),
                )
                .h(px(28.0))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .cursor_pointer()
                .hover(move |s| s.bg(palette.bg_hover))
                .text_size(px(12.0))
                .text_color(palette.accent)
                .child(format!("Create \"{trimmed}\""))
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

    let card = div()
        .id("desktop.page_header.tag_picker")
        .snapshot("desktop.page_header.tag_picker", Some("desktop.shell.root"))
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
        .on_key_down(cx.listener(handle_tag_picker_key))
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

fn handle_tag_picker_key(
    shell: &mut DesktopShellView,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let key = event.keystroke.key.as_str();
    if key == "escape" {
        shell.close_page_header_overlay(window, cx);
        window.prevent_default();
        cx.stop_propagation();
        return;
    }
    if key == "enter" {
        let info = shell.page_header_overlay.as_ref().and_then(|overlay| {
            let PageHeaderOverlayKind::TagPicker { query } = &overlay.kind else {
                return None;
            };
            let trimmed = query.trim();
            (!trimmed.is_empty()).then(|| {
                (
                    overlay.pane_id,
                    overlay.tab_id,
                    overlay.doc_id.clone(),
                    trimmed.to_owned(),
                )
            })
        });
        if let Some((pane_id, tab_id, doc_id, name)) = info {
            if shell.is_pane_readonly(pane_id, tab_id, &doc_id) {
                shell.close_page_header_overlay(window, cx);
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            let existing = shell
                .state
                .store
                .all_tags_with_counts()
                .into_iter()
                .map(|(id, _, _)| id)
                .find(|id| {
                    shell
                        .state
                        .store
                        .views()
                        .tag_label(id)
                        .eq_ignore_ascii_case(&name)
                });
            let changed = match existing {
                Some(tag_id) => shell.toggle_doc_tag(&doc_id, &tag_id),
                None => shell.create_and_attach_doc_tag(&doc_id, &name),
            };
            if changed {
                shell.flush_persistence();
            }
            shell.close_page_header_overlay(window, cx);
            window.prevent_default();
            cx.stop_propagation();
        }
        return;
    }
    if key == "backspace" {
        if let Some(overlay) = &mut shell.page_header_overlay
            && let PageHeaderOverlayKind::TagPicker { query } = &mut overlay.kind
        {
            query.pop();
            cx.notify();
        }
        window.prevent_default();
        cx.stop_propagation();
        return;
    }
    if !event.keystroke.modifiers.control
        && !event.keystroke.modifiers.platform
        && !event.keystroke.modifiers.alt
        && let Some(ch) = event.keystroke.key_char.as_deref()
        && !ch.chars().any(char::is_control)
    {
        if let Some(overlay) = &mut shell.page_header_overlay
            && let PageHeaderOverlayKind::TagPicker { query } = &mut overlay.kind
        {
            query.push_str(ch);
            cx.notify();
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}
