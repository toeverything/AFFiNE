//! Reusable row and header builders for the mobile `Explorer` (`All Docs`) route.

use affine_client::{DirectKind, NavTarget, Origin};
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{a11y::derive_explorer_doc_origin, home_model::HomeDocIcon, strings::MobileStrings};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

#[derive(Clone, Copy)]
pub(super) struct ExplorerEnv<'a> {
    pub palette: MobilePalette,
    pub dir: Direction,
    pub strings: &'static MobileStrings,
    pub a11y_bounds: &'a A11yBoundsMap,
}

/// The `+` of a folder: a new document in that folder.
fn new_doc_button(
    folder_id: SharedString,
    env: ExplorerEnv<'_>,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let palette = env.palette;
    div()
        .id("mobile.explorer.new_doc_btn")
        .snapshot(
            ui::snap_id!("mobile.explorer.new_doc_btn"),
            Some("mobile.shell.root"),
        )
        .relative()
        .w(px(44.0))
        .h(px(44.0))
        .flex_shrink(0.0)
        .rounded(px(10.0))
        .bg(palette.accent_soft)
        .flex()
        .items_center()
        .justify_center()
        .on_click(cx.listener(move |this, _, _, cx| {
            let t = this.now_ms(cx);
            this.create_doc_action(Some(folder_id.as_ref()), t);
            cx.notify();
        }))
        .child(a11y_bounds_probe(
            "mobile.explorer.new_doc_btn",
            env.a11y_bounds.clone(),
        ))
        .child(
            svg()
                .data(icons::PLUS.svg.as_bytes())
                .w(px(18.0))
                .h(px(18.0))
                .text_color(palette.accent),
        )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn explorer_doc_row(
    row_id: SharedString,
    doc_id: SharedString,
    doc_title: SharedString,
    doc_icon: HomeDocIcon,
    row_h: f32,
    top_border: bool,
    publish_visible: bool,
    env: ExplorerEnv<'_>,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let (palette, dir) = (env.palette, env.dir);
    let icon = match doc_icon {
        HomeDocIcon::Page => icons::PAGE,
        HomeDocIcon::Edgeless => icons::EDGELESS,
        HomeDocIcon::Today => icons::TODAY,
    };
    let mut row = row_dir(dir)
        .id(row_id.clone())
        .relative()
        .w_full()
        .h(px(row_h))
        .flex_shrink(0.0)
        .gap(px(10.0))
        .ps(px(14.0), dir)
        .pe(px(14.0), dir)
        .overflow_hidden()
        .on_click(cx.listener(move |this, _, _, cx| {
            let origin = derive_explorer_doc_origin(&mut this.state, &doc_id);
            this.state.open_doc(&doc_id, origin);
            cx.notify();
        }))
        .child(
            svg()
                .data(icon.svg.as_bytes())
                .w(px(16.0))
                .h(px(16.0))
                .flex_shrink(0.0)
                .text_color(palette.icon_primary),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(doc_title),
        );
    if publish_visible {
        row = row
            .snapshot(ui::snap_id!("{row_id}"), Some("mobile.shell.root"))
            .child(a11y_bounds_probe(row_id, env.a11y_bounds.clone()));
    }
    if top_border {
        row = row.border_t(px(1.0)).border_color(palette.border);
    }
    row
}

/// Vertical scrollable viewport for Explorer content with wheel and pointer-drag scrolling.
pub(super) fn explorer_scroll_viewport(
    scroll_y: f32,
    max_scroll: f32,
    inner: ui::AnyElement,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    div()
        .id("mobile.explorer.scroll_viewport")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .relative()
        .overflow_hidden()
        .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
            let dy: f32 = event.delta.pixel_delta(px(24.0)).y.into();
            if dy.abs() > 0.01 {
                this.state.scroll_explorer_by(-dy, max_scroll);
                cx.notify();
            }
        }))
        .child(div().w_full().mt(px(-scroll_y)).child(inner))
}

pub(super) fn drilldown_header(
    title: String,
    parent_target: NavTarget,
    back_label: String,
    new_doc_folder_id: Option<SharedString>,
    env: ExplorerEnv<'_>,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let (palette, dir) = (env.palette, env.dir);
    let mut bar = row_dir(dir)
        .id("mobile.explorer.header")
        .snapshot(
            ui::snap_id!("mobile.explorer.header"),
            Some("mobile.shell.root"),
        )
        .w_full()
        .h(px(56.0))
        .flex_shrink(0.0)
        .bg(palette.bg_surface)
        .border_b_1()
        .border_color(palette.border)
        .ps(px(8.0), dir)
        .pe(px(12.0), dir)
        .gap(px(8.0))
        .child(
            row_dir(dir)
                .id("mobile.explorer.back_btn")
                .snapshot(
                    ui::snap_id!("mobile.explorer.back_btn"),
                    Some("mobile.shell.root"),
                )
                .relative()
                .h(px(44.0))
                .min_w(px(64.0))
                .gap(px(4.0))
                .ps(px(4.0), dir)
                .pe(px(8.0), dir)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state
                        .navigate_back_or_replace(parent_target.clone(), t);
                    cx.notify();
                }))
                .child(a11y_bounds_probe(
                    "mobile.explorer.back_btn",
                    env.a11y_bounds.clone(),
                ))
                .child(
                    svg()
                        .data(icons::ARROW_LEFT_SMALL.svg.as_bytes())
                        .mirror_in_rtl(true)
                        .w(px(15.0))
                        .h(px(15.0))
                        .text_color(palette.accent),
                )
                .child(
                    div()
                        .text_size(px(14.0))
                        .text_color(palette.accent)
                        .child(back_label),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(16.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(title),
        );
    if let Some(fid) = new_doc_folder_id {
        bar = bar.child(new_doc_button(fid, env, cx));
    }
    bar
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use affine_client::{DirectKind, NavTarget, Origin};
    use ui::{Application, HeadlessPlatform, audit_frame_snapshot, prelude::*};
    use ui_tokens::ThemeMode;

    use crate::{
        MobileLocale, MobileTab, register_mobile_fonts, seed_showcase_state, state::DocMode,
        views::MobileShellView,
    };

    #[test]
    fn explorer_drilldown_doc_rows_render_doc_type_icons_across_views() {
        for (target, expected_docs, extra_trash) in [
            (
                NavTarget::Collection("col-core".into()),
                vec!["doc-arch", "doc-sync", "doc-journal"],
                false,
            ),
            (
                NavTarget::Tag("rust".into()),
                vec!["doc-arch", "doc-sync"],
                false,
            ),
            (
                NavTarget::Folder("f-mobile".into()),
                vec!["doc-arch", "doc-sync"],
                false,
            ),
            (NavTarget::Trash, vec!["doc-arch"], true),
        ] {
            let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-09");
            {
                let ws = state.active_workspace_mut();
                ws.doc_mut("doc-sync").unwrap().primary_mode = DocMode::Edgeless;
                ws.doc_mut("doc-sync").unwrap().tags.push("rust".into());
                ws.collections[0].doc_ids.push("doc-sync".into());
                ws.collections[0].doc_ids.push("doc-journal".into());
                if extra_trash {
                    ws.doc_mut("doc-arch").unwrap().trashed = true;
                }
            }
            state.switch_tab(MobileTab::Explorer, 0.0);
            state.navigate_target(target.clone(), Origin::Direct(DirectKind::AllDocs));

            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let window_slot = Rc::new(RefCell::new(None));
            let slot = window_slot.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                register_mobile_fonts(cx).unwrap();
                let wh = cx
                    .open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(|cx| MobileShellView::new(state, cx))
                    })
                    .unwrap();
                *slot.borrow_mut() = Some(wh);
            });
            let win = window_slot.borrow_mut().take().unwrap();
            platform.windows()[0].request_frame();
            platform.run_until_parked();

            let (snap, img) = app.update(|cx| {
                win.update(cx, |_, window, _| {
                    (
                        window.frame_snapshot().clone(),
                        window.render_to_image().unwrap(),
                    )
                })
                .unwrap()
            });
            let violations = audit_frame_snapshot(&snap);
            assert!(
                violations.is_empty(),
                "frame violations for {target:?}: {violations:?}"
            );
            let mut doc_masks = Vec::new();
            for doc_id in expected_docs {
                let row_id = format!("mobile.explorer.doc.14:ws-mobile-rust{doc_id}");
                let row = snap
                    .elements
                    .get(&row_id)
                    .unwrap_or_else(|| panic!("missing row `{row_id}` in {target:?}"));
                let bg = img
                    .get_pixel((row.bounds.x + 6.0) as u32, (row.bounds.y + 20.0) as u32)
                    .0;
                let x0 = (row.bounds.x + 13.0).round() as u32;
                let y0 = (row.bounds.y + 13.0).round() as u32;
                let mut mask = Vec::new();
                for dy in 0..20_u32 {
                    for dx in 0..18_u32 {
                        let px = img.get_pixel(x0 + dx, y0 + dy).0;
                        let diff = [0, 1, 2]
                            .into_iter()
                            .map(|c| px[c].abs_diff(bg[c]))
                            .max()
                            .unwrap_or(0);
                        if diff >= 20 {
                            mask.push((dx, dy));
                        }
                    }
                }
                assert!(
                    mask.len() >= 20,
                    "expected 16x16 doc type icon pixels inside `{row_id}` ({:?}) for {target:?}; ink_pixels={}",
                    row.bounds,
                    mask.len()
                );
                doc_masks.push(mask);
            }
            if doc_masks.len() == 3 {
                assert_ne!(
                    doc_masks[0], doc_masks[1],
                    "Page and Edgeless doc icons should render distinct bitmaps"
                );
                assert_ne!(
                    doc_masks[0], doc_masks[2],
                    "Page and Today doc icons should render distinct bitmaps"
                );
                assert_ne!(
                    doc_masks[1], doc_masks[2],
                    "Edgeless and Today doc icons should render distinct bitmaps"
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn explorer_meta_row(
    id: &'static str,
    label: &'static str,
    count: usize,
    target: NavTarget,
    row_h: f32,
    publish_visible: bool,
    env: ExplorerEnv<'_>,
    top_border: bool,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let (palette, dir) = (env.palette, env.dir);
    let mut row = row_dir(dir)
        .id(id)
        .relative()
        .w_full()
        .h(px(row_h))
        .flex_shrink(0.0)
        .justify_between()
        .ps(px(14.0), dir)
        .pe(px(14.0), dir)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.state
                .navigate_target(target.clone(), Origin::Direct(DirectKind::AllDocs));
            cx.notify();
        }))
        .child(
            div()
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .child(label),
        )
        .child(
            div()
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(8.0))
                .bg(palette.bg_pill)
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child(count.to_string()),
        );
    if publish_visible {
        row = row
            .snapshot(ui::snap_id!("{id}"), Some("mobile.shell.root"))
            .child(a11y_bounds_probe(id, env.a11y_bounds.clone()));
    }
    if top_border {
        row = row.border_t(px(1.0)).border_color(palette.border);
    }
    row
}
