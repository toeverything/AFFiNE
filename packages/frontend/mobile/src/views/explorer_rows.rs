//! Reusable row and header builders for the mobile `Explorer` (`All Docs`) route.

use affine_client::{DirectKind, NavTarget, Origin};
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{a11y::derive_explorer_doc_origin, strings::MobileStrings};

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

pub(super) fn new_doc_button(
    folder_id: Option<String>,
    env: ExplorerEnv<'_>,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let palette = env.palette;
    div()
        .id("mobile.explorer.new_doc_btn")
        .snapshot("mobile.explorer.new_doc_btn", Some("mobile.shell.root"))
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
            this.create_doc_action(folder_id.as_deref(), t);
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
    row_id: String,
    doc_id: String,
    doc_title: String,
    row_h: f32,
    top_border: bool,
    publish_visible: bool,
    env: ExplorerEnv<'_>,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let (palette, dir) = (env.palette, env.dir);
    let mut row = row_dir(dir)
        .id(row_id.clone())
        .relative()
        .w_full()
        .h(px(row_h))
        .flex_shrink(0.0)
        .ps(px(14.0), dir)
        .pe(px(14.0), dir)
        .overflow_hidden()
        .on_click(cx.listener(move |this, _, _, cx| {
            let origin = derive_explorer_doc_origin(&mut this.state, &doc_id);
            this.state.open_doc(&doc_id, origin);
            cx.notify();
        }))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .overflow_hidden()
                .child(doc_title),
        );
    if publish_visible {
        row = row
            .snapshot(row_id.clone(), Some("mobile.shell.root"))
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
    new_doc_folder_id: Option<String>,
    env: ExplorerEnv<'_>,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let (palette, dir) = (env.palette, env.dir);
    let mut bar = row_dir(dir)
        .id("mobile.explorer.header")
        .snapshot("mobile.explorer.header", Some("mobile.shell.root"))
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
                .snapshot("mobile.explorer.back_btn", Some("mobile.shell.root"))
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
        bar = bar.child(new_doc_button(Some(fid), env, cx));
    }
    bar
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
            .snapshot(id, Some("mobile.shell.root"))
            .child(a11y_bounds_probe(id, env.a11y_bounds.clone()));
    }
    if top_border {
        row = row.border_t(px(1.0)).border_color(palette.border);
    }
    row
}

#[allow(clippy::too_many_arguments)]
pub(super) fn explorer_compact_meta_cell(
    id: &'static str,
    label: &'static str,
    count: usize,
    target: NavTarget,
    env: ExplorerEnv<'_>,
    leading_border: bool,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let (palette, dir) = (env.palette, env.dir);
    let mut cell = row_dir(dir)
        .id(id)
        .snapshot(id, Some("mobile.shell.root"))
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .h(px(44.0))
        .justify_center()
        .gap(px(4.0))
        .px(px(6.0))
        .overflow_hidden()
        .on_click(cx.listener(move |this, _, _, cx| {
            this.state
                .navigate_target(target.clone(), Origin::Direct(DirectKind::AllDocs));
            cx.notify();
        }))
        .child(a11y_bounds_probe(id, env.a11y_bounds.clone()))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(palette.text_primary)
                .overflow_hidden()
                .child(label),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_secondary)
                .child(count.to_string()),
        );
    if leading_border {
        cell = if dir.is_rtl() {
            cell.border_r(px(1.0)).border_color(palette.border)
        } else {
            cell.border_l(px(1.0)).border_color(palette.border)
        };
    }
    cell
}
