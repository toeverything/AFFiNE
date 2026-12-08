//! The document header and embedded editor.

use ui::{
    Context, Direction, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, canvas, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    state::{MobileAppState, MobileBackCoordinator, MobileSheet},
    strings::MobileStrings,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    a11y_bounds_probe_border,
    journal_date_strip::render_journal_date_strip,
    page_immersive::{PAGE_SHARE_ID, PageChrome},
    row_dir,
};

fn collaborator_color(hex: &str, client_id: u64, idx: usize, fallback: Hsla) -> Hsla {
    let trimmed = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    if trimmed.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&trimmed[0..2], 16),
            u8::from_str_radix(&trimmed[2..4], 16),
            u8::from_str_radix(&trimmed[4..6], 16),
        )
    {
        return ui::Rgba {
            r: f32::from(r) / 255.0,
            g: f32::from(g) / 255.0,
            b: f32::from(b) / 255.0,
            a: 1.0,
        }
        .into();
    }
    const PALETTE: [(u8, u8, u8); 4] = [
        (37, 99, 235),  // blue
        (5, 150, 105),  // emerald
        (217, 119, 6),  // amber
        (124, 58, 237), // violet
    ];
    let slot = ((client_id as usize).wrapping_add(idx)) % PALETTE.len();
    let (r, g, b) = PALETTE[slot];
    let _ = fallback;
    ui::Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: 1.0,
    }
    .into()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_page(
    state: &mut MobileAppState,
    doc_id: &str,
    (viewport_w, viewport_h): (f32, f32),
    chrome: PageChrome,
    editor_entity: Option<ui::Entity<playground::PlaygroundView>>,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let compact_h = viewport_h < 420.0;
    let font_scale = state.font_scale.max(0.5);
    let doc_opt = state.doc_by_id(doc_id).cloned();
    let ws_id = state.active_workspace_id().to_string();
    let writable = state.can_write_doc(&ws_id, doc_id);
    let in_trash = doc_opt.as_ref().is_some_and(|doc| doc.trashed);
    let scroll_y = editor_entity
        .as_ref()
        .map_or(0.0, |editor| editor.read(cx).scroll_offset());
    let title = doc_opt
        .as_ref()
        .filter(|_| state.page_header_shows_title(doc_id, scroll_y))
        .map(|doc| doc.display_title(state.locale()));

    let header = row_dir(dir)
        .id("mobile.page.header")
        .snapshot("mobile.page.header", Some("mobile.shell.root"))
        .w_full()
        .h(px(52.0))
        .flex_shrink(0.0)
        .bg(palette.bg_surface)
        .border_b_1()
        .border_color(palette.border)
        .ps(px(8.0), dir)
        .pe(px(8.0), dir)
        .justify_between()
        .child(
            // `NavigationBackButton`: a 24 px icon with 10 px padding, no label.
            div()
                .id("mobile.page.back_btn")
                .snapshot("mobile.page.back_btn", Some("mobile.shell.root"))
                .relative()
                .size(px(44.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| {
                    let t = this.now_ms(cx);
                    MobileBackCoordinator::handle_back(&mut this.state, t);
                    cx.notify();
                }))
                .child(a11y_bounds_probe(
                    "mobile.page.back_btn",
                    a11y_bounds.clone(),
                ))
                .child(
                    svg()
                        .data(icons::ARROW_LEFT_SMALL.svg.as_bytes())
                        .mirror_in_rtl(true)
                        .size(px(24.0))
                        .text_color(palette.icon_primary),
                ),
        )
        .relative()
        // The title centers on the whole header (`PageHeader` `content.center`) and leaves
        // 100 px on each side to the buttons (`headerContent`, `calc(100% - 200px)`).
        .child(
            div()
                .absolute()
                .top_0()
                .bottom(px(0.0))
                .inset_s(px(100.0), dir)
                .inset_e(px(100.0), dir)
                .flex()
                .items_center()
                .justify_center()
                .text_align(ui::TextAlign::Center)
                .text_size(px(15.0 * font_scale))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .truncate()
                .children(title.map(|title| {
                    div()
                        .id("mobile.page.header_title")
                        .snapshot(
                            ui::snap_id!("mobile.page.header_title"),
                            Some("mobile.shell.root"),
                        )
                        .truncate()
                        .child(title)
                })),
        )
        .child({
            let mut trailing = row_dir(dir).flex_shrink(0.0).gap(px(4.0));
            if !state.cloud.page_collaborators.is_empty() {
                let mut pill = row_dir(dir)
                    .id("mobile.page.collaborators")
                    .snapshot("mobile.page.collaborators", Some("mobile.shell.root"))
                    .h(px(30.0))
                    .px(px(5.0))
                    .rounded(px(15.0))
                    .bg(palette.bg_pill)
                    .border_1()
                    .border_color(palette.border)
                    .gap(px(3.0))
                    .child(a11y_bounds_probe(
                        "mobile.page.collaborators",
                        a11y_bounds.clone(),
                    ));
                for (idx, collab) in state.cloud.page_collaborators.iter().take(2).enumerate() {
                    let bg =
                        collaborator_color(&collab.color, collab.client_id, idx, palette.accent);
                    pill = pill.child(
                        div()
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(11.0))
                            .bg(bg)
                            .border_1()
                            .border_color(palette.bg_surface)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.0))
                            .font_weight(ui::FontWeight::SEMIBOLD)
                            .text_color(ui::white())
                            .child(collab.initials.clone()),
                    );
                }
                if state.cloud.page_collaborators.len() > 2 {
                    pill = pill.child(
                        div()
                            .text_size(px(10.0))
                            .text_color(palette.text_secondary)
                            .child(format!("+{}", state.cloud.page_collaborators.len() - 2)),
                    );
                }
                trailing = trailing.child(pill);
            }
            if !in_trash && state.page_toggles_readonly(doc_id) {
                // `readonly-toggle-button`: shows the mode the page is in, a tap flips it.
                let icon = if state.page_readonly(doc_id) {
                    icons::VIEW
                } else {
                    icons::EDIT
                };
                trailing = trailing.child(
                    div()
                        .id("mobile.page.readonly_toggle")
                        .snapshot("mobile.page.readonly_toggle", Some("mobile.shell.root"))
                        .relative()
                        .w(px(44.0))
                        .h(px(44.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.toggle_page_readonly();
                            cx.notify();
                        }))
                        .child(a11y_bounds_probe(
                            "mobile.page.readonly_toggle",
                            a11y_bounds.clone(),
                        ))
                        .child(
                            svg()
                                .data(icon.svg.as_bytes())
                                .size(px(24.0))
                                .text_color(palette.icon_primary),
                        ),
                );
            }
            if !writable && doc_opt.is_some() && !in_trash {
                trailing = trailing.child(
                    div()
                        .id("mobile.page.readonly_status")
                        .relative()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(4.0))
                        .bg(palette.bg_pill)
                        .text_color(palette.text_secondary)
                        .text_size(px(12.0))
                        .child(a11y_bounds_probe(
                            "mobile.page.readonly_status",
                            a11y_bounds.clone(),
                        ))
                        .child(strings.readonly_toggle_read_only),
                );
            }
            if state.page_shows_share(doc_id) {
                let share_doc = doc_id.to_string();
                trailing = trailing.child(
                    div()
                        .id(PAGE_SHARE_ID)
                        .snapshot(ui::snap_id!("{PAGE_SHARE_ID}"), Some("mobile.shell.root"))
                        .relative()
                        .w(px(44.0))
                        .h(px(44.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.state.page_shows_share(&share_doc) {
                                this.open_share_action(&share_doc, cx);
                            }
                            cx.notify();
                        }))
                        .child(a11y_bounds_probe(PAGE_SHARE_ID, a11y_bounds.clone()))
                        .child(
                            svg()
                                .data(icons::SHARE.svg.as_bytes())
                                .size(px(24.0))
                                .text_color(palette.icon_primary),
                        ),
                );
            }
            if !in_trash {
                trailing = trailing.child(
                    div()
                        .id("mobile.page.more_btn")
                        .snapshot("mobile.page.more_btn", Some("mobile.shell.root"))
                        .relative()
                        .w(px(44.0))
                        .h(px(44.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let t = this.now_ms(cx);
                            this.state.open_sheet_from(
                                MobileSheet::DocActions,
                                Some("mobile.page.more_btn"),
                                t,
                            );
                            cx.notify();
                        }))
                        .child(a11y_bounds_probe(
                            "mobile.page.more_btn",
                            a11y_bounds.clone(),
                        ))
                        .child(
                            svg()
                                .data(icons::MORE_HORIZONTAL.svg.as_bytes())
                                .size(px(24.0))
                                .text_color(palette.icon_primary),
                        ),
                );
            }
            trailing
        });

    let mut page_col = div()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .children((!chrome.hidden).then_some(header));
    if !in_trash
        && !chrome.hidden
        && let Some(strip) = render_journal_date_strip(
            state,
            doc_id,
            viewport_h,
            palette,
            dir,
            strings,
            a11y_bounds,
            cx,
        )
    {
        page_col = page_col.child(strip);
    }

    let mut chrome_strip = div()
        .w_full()
        .flex_shrink(0.0)
        .px(px(if compact_h { 8.0 } else { 16.0 }))
        .pt(px(if compact_h { 4.0 } else { 10.0 }))
        .pb(px(if compact_h { 2.0 } else { 8.0 }))
        .flex()
        .flex_col()
        .gap(px(if compact_h { 6.0 } else { 8.0 }));

    if doc_opt.is_none() {
        let not_found_body = div()
            .id("mobile.page.not_found")
            .snapshot("mobile.page.not_found", Some("mobile.shell.root"))
            .flex_1()
            .min_h(px(0.0))
            .p(px(24.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(18.0 * font_scale))
                    .text_color(palette.text_primary)
                    .child(strings.doc_not_found_title),
            )
            .child(
                div()
                    .text_size(px(13.0 * font_scale))
                    .text_color(palette.text_secondary)
                    .child(strings.doc_not_found_body),
            )
            .child(
                div()
                    .id("mobile.page.not_found_back_btn")
                    .snapshot("mobile.page.not_found_back_btn", Some("mobile.shell.root"))
                    .relative()
                    .h(px(44.0))
                    .min_w(px(120.0))
                    .px(px(16.0))
                    .rounded(px(10.0))
                    .bg(palette.accent)
                    .text_color(ui::white())
                    .text_size(px(14.0 * font_scale))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let t = this.now_ms(cx);
                        MobileBackCoordinator::handle_back(&mut this.state, t);
                        cx.notify();
                    }))
                    .child(a11y_bounds_probe(
                        "mobile.page.not_found_back_btn",
                        a11y_bounds.clone(),
                    ))
                    .child(strings.back_label),
            );
        return page_col.child(not_found_body);
    }

    if in_trash {
        let scoped = crate::encode_scoped_doc_target(&ws_id, doc_id);
        let restore_ws = ws_id.clone();
        let restore_doc_id = doc_id.to_string();
        let restore_id = format!("mobile.page.trash_restore_btn.{scoped}");
        let delete_ws = ws_id.clone();
        let delete_doc_id = doc_id.to_string();
        let delete_id = format!("mobile.page.trash_delete_btn.{scoped}");
        let delete_trigger = delete_id.clone();

        let restore_btn = div()
            .id(restore_id.clone())
            .snapshot(ui::snap_id!("{restore_id}"), Some("mobile.shell.root"))
            .relative()
            .h(px(44.0))
            .min_w(px(64.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .bg(palette.bg_surface)
            .border_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0 * font_scale))
            .text_color(palette.text_primary)
            .on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                if this.state.can_write_doc(&restore_ws, &restore_doc_id) {
                    this.restore_doc_action(&restore_ws, &restore_doc_id, t);
                }
                cx.notify();
            }))
            .child(a11y_bounds_probe_border(
                restore_id,
                a11y_bounds.clone(),
                1.0,
            ))
            .child(strings.restore_doc_label);

        let delete_btn = div()
            .id(delete_id.clone())
            .snapshot(ui::snap_id!("{delete_id}"), Some("mobile.shell.root"))
            .relative()
            .h(px(44.0))
            .min_w(px(88.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .bg(palette.danger)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0 * font_scale))
            .text_color(ui::white())
            .on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.request_delete_doc_scoped(
                    &delete_ws,
                    &delete_doc_id,
                    Some(&delete_trigger),
                    t,
                );
                cx.notify();
            }))
            .child(a11y_bounds_probe(delete_id, a11y_bounds.clone()))
            .child(strings.delete_permanently_label);

        let actions = row_dir(dir)
            .gap(px(8.0))
            .children(writable.then_some(restore_btn))
            .children(writable.then_some(delete_btn));
        let badge = div()
            .text_size(px(12.0 * font_scale))
            .text_color(palette.danger)
            .align_start_for(dir)
            .child(strings.in_trash_badge);
        let banner = if viewport_w >= 360.0 {
            row_dir(dir)
                .id("mobile.page.trash_banner")
                .snapshot("mobile.page.trash_banner", Some("mobile.shell.root"))
                .w_full()
                .p(px(if compact_h { 6.0 } else { 10.0 }))
                .rounded(px(10.0))
                .bg(palette.danger_soft)
                .justify_between()
                .gap(px(8.0))
                .child(badge)
                .child(actions)
                .into_any_element()
        } else {
            div()
                .id("mobile.page.trash_banner")
                .snapshot("mobile.page.trash_banner", Some("mobile.shell.root"))
                .w_full()
                .p(px(if compact_h { 6.0 } else { 10.0 }))
                .rounded(px(10.0))
                .bg(palette.danger_soft)
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(badge)
                .child(actions)
                .into_any_element()
        };
        chrome_strip = chrome_strip.child(banner);
    }

    let mut editor_host = div()
        .id("mobile.page.editor_host")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .flex()
        .flex_col()
        .overflow_hidden();
    if chrome.immersive {
        editor_host = super::page_immersive::immersive_canvas_taps(editor_host, cx);
    }
    if let Some(editor) = editor_entity {
        // Lay out the editor after the shell has measured the header and banner.
        editor_host = editor_host.child(
            canvas(
                move |bounds, window, cx| {
                    editor.update(cx, |view, _| {
                        view.set_embedded_bounds(
                            bounds.size.width.into(),
                            bounds.size.height.into(),
                        );
                    });
                    let mut element = editor.into_any_element();
                    element.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
                    element
                },
                |_, mut element, window, cx| element.paint(window, cx),
            )
            .size_full(),
        );
    }

    page_col
        .children(in_trash.then_some(chrome_strip))
        .child(editor_host)
}
