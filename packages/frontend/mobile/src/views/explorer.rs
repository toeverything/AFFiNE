//! Mobile `Explorer` (`All Docs`) tab with true pre-order DFS folder hierarchy and
//! drill-down sub-views for `Folder`, `Collection`, `Tag`, and `Trash`.
//!
//! Every list mounts only the rows inside the scroll viewport plus a small overscan; spacers
//! stand in for the rest so the content height and the pixels stay the same.

use affine_client::{DirectKind, NavTarget, Origin};
use affine_i18n::Key;
use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::{LogicalStyled, VirtualWindow};
use ui_tokens::icons;

use crate::{
    explorer_model::{
        ExplorerModel, ExplorerRow, LIST_ROW_H, LIST_TOP, RootGeometry, RowAction, explorer_model,
        fully_visible, row_window,
    },
    home_model::HomeDocIcon,
    state::MobileAppState,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    explorer_cards::{render_cards, render_tabs},
    explorer_rows::{
        ExplorerEnv, drilldown_header, explorer_doc_row, explorer_meta_row,
        explorer_scroll_viewport,
    },
    row_dir,
};

/// Scroll position and viewport of one Explorer frame.
#[derive(Clone, Copy)]
struct Viewport {
    scroll_y: f32,
    avail_h: f32,
}

pub(super) fn render_explorer(
    state: &mut MobileAppState,
    viewport_h: f32,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let env = ExplorerEnv {
        palette,
        dir,
        locale,
        a11y_bounds,
    };
    let model = explorer_model(state);
    let (avail_h, max_scroll) = model.scroll_metrics(viewport_h);
    state.explorer_scroll_y = state.explorer_scroll_y.clamp(0.0, max_scroll);
    let vp = Viewport {
        scroll_y: state.explorer_scroll_y,
        avail_h,
    };
    let mut mounted = 0usize;
    let target = crate::explorer_model::current_target(state).clone();
    let header = if model.tabs {
        render_tabs(state, env, cx).into_any_element()
    } else {
        drilldown_header(
            model.title.clone(),
            model.parent_target.clone().unwrap_or(NavTarget::AllDocs),
            model.back_label.clone(),
            match &target {
                NavTarget::Folder(id) => Some(ui::SharedString::from(id.as_str())),
                _ => None,
            },
            env,
            cx,
        )
        .into_any_element()
    };
    let inner = if model.is_root {
        render_root(state, &model, viewport_h, vp, env, &mut mounted, cx)
    } else {
        render_drilldown(state, &model, &target, vp, env, &mut mounted, cx)
    };
    state
        .active_workspace()
        .derived
        .record_explorer_mounted_rows(mounted);
    div()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(header)
        .child(explorer_scroll_viewport(vp.scroll_y, max_scroll, inner, cx))
}

fn list_card(palette: MobilePalette) -> ui::Div {
    div()
        .w_full()
        .rounded(px(12.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden()
}

fn spacer(h: f32) -> ui::Div {
    div().w_full().h(px(h)).flex_shrink(0.0)
}

/// Fill `card` with the rows of `window`, standing in spacers for the unmounted rows.
fn mount_window(
    mut card: ui::Div,
    rows: &[ExplorerRow],
    window: &VirtualWindow,
    mounted: &mut usize,
    mut build: impl FnMut(usize, &ExplorerRow) -> ui::AnyElement,
) -> ui::Div {
    if window.leading_spacer > 0.0 {
        card = card.child(spacer(window.leading_spacer));
    }
    for idx in window.visible_range.clone() {
        card = card.child(build(idx, &rows[idx]));
    }
    *mounted += window.visible_range.len();
    if window.trailing_spacer > 0.0 {
        card = card.child(spacer(window.trailing_spacer));
    }
    card
}

#[allow(clippy::too_many_arguments)]
fn folder_row(
    row: &ExplorerRow,
    row_h: f32,
    indent: f32,
    clip: bool,
    publish_visible: bool,
    top_border: bool,
    env: ExplorerEnv<'_>,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let (palette, dir) = (env.palette, env.dir);
    let RowAction::Folder(folder_id) = &row.action else {
        return div().into_any_element();
    };
    let folder_id = folder_id.clone();
    let mut el = row_dir(dir)
        .id(row.element_id.clone())
        .relative()
        .w_full()
        .h(px(row_h))
        .flex_shrink(0.0)
        .gap(px(10.0))
        .ps(px(indent), dir)
        .pe(px(14.0), dir);
    if clip {
        el = el.overflow_hidden();
    }
    let mut el = el
        .on_click(cx.listener(move |this, _, _, cx| {
            this.state.navigate_target(
                NavTarget::Folder(folder_id.to_string()),
                Origin::Direct(DirectKind::AllDocs),
            );
            cx.notify();
        }))
        .child(
            svg()
                .data(icons::FOLDER.svg.as_bytes())
                .mirror_in_rtl(true)
                .w(px(16.0))
                .h(px(16.0))
                .text_color(palette.accent),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(row.label_shared.clone()),
        );
    if publish_visible {
        el = el
            .snapshot(ui::snap_id!("{}", row.id), Some("mobile.shell.root"))
            .child(a11y_bounds_probe(
                row.element_id.clone(),
                env.a11y_bounds.clone(),
            ));
    }
    if top_border {
        el = el.border_t(px(1.0)).border_color(palette.border);
    }
    el.into_any_element()
}

fn index_row(
    state: &MobileAppState,
    row: &ExplorerRow,
    publish_visible: bool,
    top_border: bool,
    env: ExplorerEnv<'_>,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let (palette, dir) = (env.palette, env.dir);
    let RowAction::Navigate(target) = &row.action else {
        return div().into_any_element();
    };
    let ws_id = state.active_workspace_id().to_string();
    let (leading, fav_target, star_id) = match target {
        NavTarget::Collection(col_id) => (
            Some(
                svg()
                    .data(icons::VIEW_LAYERS.svg.as_bytes())
                    .w(px(24.0))
                    .h(px(24.0))
                    .flex_shrink(0.0)
                    .text_color(palette.icon_primary)
                    .into_any_element(),
            ),
            (!col_id.is_empty())
                .then(|| FavoriteRef::new(FavoriteKind::Collection, col_id.as_str())),
            (!col_id.is_empty()).then(|| {
                let scoped = crate::encode_scoped_doc_target(&ws_id, col_id);
                ui::SharedString::from(format!("mobile.explorer.star.collection.{scoped}"))
            }),
        ),
        NavTarget::Tag(tag_id) => {
            let dot_color = palette.tag_dot_color(
                state
                    .active_workspace()
                    .tag_colors
                    .get(tag_id.as_str())
                    .map(String::as_str),
            );
            (
                Some(
                    div()
                        .size(px(24.0))
                        .flex_shrink(0.0)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(px(12.0)).rounded(px(6.0)).bg(dot_color))
                        .into_any_element(),
                ),
                (!tag_id.is_empty()).then(|| FavoriteRef::new(FavoriteKind::Tag, tag_id.as_str())),
                (!tag_id.is_empty()).then(|| {
                    let scoped = crate::encode_scoped_doc_target(&ws_id, tag_id);
                    ui::SharedString::from(format!("mobile.explorer.star.tag.{scoped}"))
                }),
            )
        }
        _ => (None, None, None),
    };
    let writable = !state.active_workspace_read_only();
    let star_btn =
        (writable)
            .then(|| fav_target.zip(star_id))
            .flatten()
            .map(|(fav_ref, star_id)| {
                let is_favorite = state.active_workspace().is_favorite_target(&fav_ref);
                let star_icon = if is_favorite {
                    icons::FAVORITED
                } else {
                    icons::FAVORITE
                };
                let ws_id = ws_id.clone();
                let mut btn = div()
                    .id(star_id.clone())
                    .relative()
                    .size(px(36.0))
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let now = this.now_ms(cx);
                        this.toggle_favorite_target_action(&ws_id, &fav_ref, now);
                        cx.notify();
                    }))
                    .child(
                        svg()
                            .data(star_icon.svg.as_bytes())
                            .size(px(20.0))
                            .text_color(if is_favorite {
                                palette.accent
                            } else {
                                palette.icon_primary
                            }),
                    );
                if publish_visible {
                    btn = btn
                        .snapshot(ui::snap_id!("{star_id}"), Some("mobile.shell.root"))
                        .child(a11y_bounds_probe(star_id, env.a11y_bounds.clone()));
                }
                btn
            });
    let trailing_pad = if star_btn.is_some() { 6.0 } else { 14.0 };
    let target = target.clone();
    let mut el = row_dir(dir)
        .id(row.element_id.clone())
        .relative()
        .w_full()
        .h(px(LIST_ROW_H))
        .flex_shrink(0.0)
        .gap(px(8.0))
        .ps(px(14.0), dir)
        .pe(px(trailing_pad), dir)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.state
                .navigate_target(target.clone(), Origin::Direct(DirectKind::AllDocs));
            cx.notify();
        }))
        .children(leading)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(row.label_shared.clone()),
        )
        .child(
            div()
                .flex_shrink(0.0)
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(8.0))
                .bg(palette.bg_pill)
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child(row.count.to_string()),
        )
        .children(star_btn);
    if publish_visible {
        el = el
            .snapshot(ui::snap_id!("{}", row.id), Some("mobile.shell.root"))
            .child(a11y_bounds_probe(
                row.element_id.clone(),
                env.a11y_bounds.clone(),
            ));
    }
    if top_border {
        el = el.border_t(px(1.0)).border_color(palette.border);
    }
    el.into_any_element()
}

fn doc_row(
    state: &MobileAppState,
    row: &ExplorerRow,
    row_h: f32,
    publish_visible: bool,
    top_border: bool,
    env: ExplorerEnv<'_>,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let RowAction::Doc(doc_id) = &row.action else {
        return div().into_any_element();
    };
    let doc_icon = state
        .doc_by_id(doc_id.as_ref())
        .map_or(HomeDocIcon::Page, |doc| {
            HomeDocIcon::from_doc(doc, &state.today_date)
        });
    explorer_doc_row(
        row.element_id.clone(),
        doc_id.clone(),
        row.label_shared.clone(),
        doc_icon,
        row_h,
        top_border,
        publish_visible,
        env,
        cx,
    )
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_root(
    state: &MobileAppState,
    model: &ExplorerModel,
    viewport_h: f32,
    vp: Viewport,
    env: ExplorerEnv<'_>,
    mounted: &mut usize,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let (palette, dir, locale) = (env.palette, env.dir, env.locale);
    let g = RootGeometry::new(viewport_h, model.folders.len(), model.cards_height());
    let row_h = g.row_h;
    let is_visible = |top: f32, h: f32| fully_visible(top, h, vp.scroll_y, vp.avail_h);

    let folder_window = row_window(
        model.folders.len(),
        row_h,
        g.folder_top,
        vp.scroll_y,
        vp.avail_h,
    );
    let folder_card = mount_window(
        list_card(palette),
        &model.folders,
        &folder_window,
        mounted,
        |idx, row| {
            let indent = 14.0 + (row.depth.min(6) as f32) * 16.0;
            let publish = is_visible(g.folder_top + (idx as f32) * row_h, row_h);
            folder_row(row, row_h, indent, true, publish, idx > 0, env, cx)
        },
    );

    let trash_card = list_card(palette).child(explorer_meta_row(
        "mobile.explorer.trash",
        Key::MobileShellTrash.t(locale),
        model.trash_count,
        NavTarget::Trash,
        row_h,
        is_visible(g.org_top, row_h),
        env,
        false,
        cx,
    ));

    let docs_card_opt = (!model.rows.is_empty()).then(|| {
        render_cards(
            state,
            model,
            vp.scroll_y,
            vp.avail_h,
            g.docs_top,
            env,
            mounted,
            cx,
        )
    });

    let heading = |label: &'static str| {
        div()
            .w_full()
            .h(px(g.heading_h))
            .text_size(px(12.0))
            .text_color(palette.text_secondary)
            .align_start_for(dir)
            .child(label)
    };
    if g.compact {
        let mut row = row_dir(dir)
            .w_full()
            .p(px(g.pad))
            .gap(px(10.0))
            .items_start()
            .child(div().flex_1().min_w(px(0.0)).child(folder_card))
            .child(div().flex_1().min_w(px(0.0)).child(trash_card));
        if let Some(docs_card) = docs_card_opt {
            row = row.child(div().flex_1().min_w(px(0.0)).child(docs_card));
        }
        row.into_any_element()
    } else {
        let mut col = div()
            .w_full()
            .p(px(g.pad))
            .flex()
            .flex_col()
            .gap(px(g.gap))
            .child(heading(Key::MobileShellFolders.t(locale)))
            .child(folder_card)
            .child(trash_card);
        if let Some(docs_card) = docs_card_opt {
            col = col
                .child(heading(Key::MobileShellDocumentsHeading.t(locale)))
                .child(docs_card);
        }
        col.into_any_element()
    }
}

fn render_drilldown(
    state: &MobileAppState,
    model: &ExplorerModel,
    target: &NavTarget,
    vp: Viewport,
    env: ExplorerEnv<'_>,
    mounted: &mut usize,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let (palette, locale) = (env.palette, env.locale);
    if model.rows.is_empty() {
        let empty_text = if matches!(target, NavTarget::Trash) {
            Key::MobileShellEmptyTrashLabel.t(locale)
        } else {
            Key::MobileShellEmptyListLabel.t(locale)
        };
        return div()
            .w_full()
            .p(px(16.0))
            .child(
                div()
                    .w_full()
                    .p(px(16.0))
                    .rounded(px(12.0))
                    .bg(palette.bg_surface)
                    .border_1()
                    .border_color(palette.border)
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .align_start_for(env.dir)
                    .child(empty_text),
            )
            .into_any_element();
    }
    let window = row_window(
        model.rows.len(),
        LIST_ROW_H,
        LIST_TOP,
        vp.scroll_y,
        vp.avail_h,
    );
    let list = mount_window(
        list_card(palette),
        &model.rows,
        &window,
        mounted,
        |idx, row| {
            let publish = fully_visible(
                LIST_TOP + (idx as f32) * LIST_ROW_H,
                LIST_ROW_H,
                vp.scroll_y,
                vp.avail_h,
            );
            match row.action {
                RowAction::Folder(_) => {
                    folder_row(row, LIST_ROW_H, 14.0, false, publish, idx > 0, env, cx)
                }
                RowAction::Doc(_) => doc_row(state, row, LIST_ROW_H, publish, idx > 0, env, cx),
                RowAction::Navigate(_) => index_row(state, row, publish, idx > 0, env, cx),
            }
        },
    );
    div().w_full().p(px(16.0)).child(list).into_any_element()
}
