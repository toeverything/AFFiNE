//! Mobile `Explorer` (`All Docs`) tab: the `Docs` cards and the drill-down sub-views for
//! `Folder`, `Collection`, `Tag`, and `Trash`.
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
        DOCS_PAD_X, DOCS_PAD_Y, ExplorerModel, ExplorerRow, LIST_ROW_H, LIST_TOP, RowAction,
        explorer_model, fully_visible, row_window,
    },
    home_model::HomeDocIcon,
    state::MobileAppState,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    explorer_cards::{render_cards, render_tabs},
    explorer_rows::{ExplorerEnv, drilldown_header, explorer_doc_row, explorer_scroll_viewport},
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
                NavTarget::Folder(id) if !state.active_workspace_read_only() => {
                    Some(ui::SharedString::from(id.as_str()))
                }
                _ => None,
            },
            env,
            cx,
        )
        .into_any_element()
    };
    let inner = if model.is_root {
        render_root(state, &model, vp, env, &mut mounted, cx)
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

fn folder_row(
    row: &ExplorerRow,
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
        .id(row.id.clone())
        .relative()
        .w_full()
        .h(px(LIST_ROW_H))
        .flex_shrink(0.0)
        .gap(px(10.0))
        .ps(px(14.0), dir)
        .pe(px(14.0), dir)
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
                .child(row.label.clone()),
        );
    if publish_visible {
        el = el
            .snapshot(
                ui::snap_id!("{}", row.id),
                Some(ui::snap_id!("mobile.shell.root")),
            )
            .child(a11y_bounds_probe(row.id.clone(), env.a11y_bounds.clone()));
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
                        .snapshot(
                            ui::snap_id!("{star_id}"),
                            Some(ui::snap_id!("mobile.shell.root")),
                        )
                        .child(a11y_bounds_probe(star_id, env.a11y_bounds.clone()));
                }
                btn
            });
    let trailing_pad = if star_btn.is_some() { 6.0 } else { 14.0 };
    let target = target.clone();
    let mut el = row_dir(dir)
        .id(row.id.clone())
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
                .child(row.label.clone()),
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
            .snapshot(
                ui::snap_id!("{}", row.id),
                Some(ui::snap_id!("mobile.shell.root")),
            )
            .child(a11y_bounds_probe(row.id.clone(), env.a11y_bounds.clone()));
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
        row.id.clone(),
        doc_id.clone(),
        row.label.clone(),
        doc_icon,
        row_h,
        top_border,
        publish_visible,
        env,
        cx,
    )
    .into_any_element()
}

/// The empty card of a list without rows.
fn empty_list(text: &'static str, env: ExplorerEnv<'_>) -> ui::AnyElement {
    let palette = env.palette;
    div()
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
                .child(text),
        )
        .into_any_element()
}

/// The `Docs` tab: the cards of the documents, `DOCS_PAD_Y` below the header and
/// `DOCS_PAD_X` from the edges, as the mobile `DocsExplorer` masonry places them.
fn render_root(
    state: &MobileAppState,
    model: &ExplorerModel,
    vp: Viewport,
    env: ExplorerEnv<'_>,
    mounted: &mut usize,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    if model.rows.is_empty() {
        return empty_list(Key::MobileShellEmptyListLabel.t(env.locale), env);
    }
    div()
        .w_full()
        .px(px(DOCS_PAD_X))
        .py(px(DOCS_PAD_Y))
        .child(render_cards(
            state,
            model,
            vp.scroll_y,
            vp.avail_h,
            DOCS_PAD_Y,
            env,
            mounted,
            cx,
        ))
        .into_any_element()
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
        return empty_list(
            if matches!(target, NavTarget::Trash) {
                Key::MobileShellEmptyTrashLabel.t(locale)
            } else {
                Key::MobileShellEmptyListLabel.t(locale)
            },
            env,
        );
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
                RowAction::Folder(_) => folder_row(row, publish, idx > 0, env, cx),
                RowAction::Doc(_) => doc_row(state, row, LIST_ROW_H, publish, idx > 0, env, cx),
                RowAction::Navigate(_) => index_row(state, row, publish, idx > 0, env, cx),
            }
        },
    );
    div().w_full().p(px(16.0)).child(list).into_any_element()
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use affine_client::{DirectKind, NavTarget, Origin};
    use ui::{Application, HeadlessPlatform, prelude::*};
    use ui_tokens::ThemeMode;

    use crate::{
        Locale, MobileTab, register_mobile_fonts, seed_showcase_state, views::MobileShellView,
    };

    #[test]
    fn folder_drilldown_hides_new_doc_button_in_read_only_workspace() {
        for read_only in [false, true] {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-09");
            state.active_workspace_mut().catalog_read_only = read_only;
            state.switch_tab(MobileTab::Explorer, 0.0);
            state.navigate_target(
                NavTarget::Folder("f-mobile".into()),
                Origin::Direct(DirectKind::AllDocs),
            );

            let has_a11y_new_doc_btn =
                crate::a11y::build_accessibility_tree(&mut state, 390.0, 844.0)
                    .nodes
                    .contains_key("mobile.explorer.new_doc_btn");
            assert_eq!(
                has_a11y_new_doc_btn, !read_only,
                "folder drilldown a11y new_doc_btn mismatch for read_only={read_only}"
            );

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

            let has_new_doc_btn = app.update(|cx| {
                win.update(cx, |_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("mobile.explorer.new_doc_btn")
                })
                .unwrap()
            });
            assert_eq!(
                has_new_doc_btn, !read_only,
                "folder drilldown new_doc_btn mismatch for read_only={read_only}"
            );
        }
    }
}
