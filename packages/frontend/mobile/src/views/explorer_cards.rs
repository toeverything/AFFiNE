//! All Docs cards and document actions.

use affine_client::{DirectKind, NavTarget, Origin};
use affine_i18n::Key;
use ui::{
    Context, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div, px,
    relative, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    a11y::{a11y_bounds_probe_clipped, a11y_bounds_probe_clipped_border},
    explorer_model::{
        CardPlacement, CardRenderMeta, EXPLORER_CARD_GAP, EXPLORER_TAB_GAP, ExplorerModel,
        RowAction, fully_visible,
    },
    state::{MobileAppState, MobileSheet},
};

use super::{
    MobileFlexExt, MobileShellView, a11y_bounds_probe,
    doc_card::{doc_tags_row, workspace_tags},
    explorer_rows::ExplorerEnv,
    row_dir,
};

pub(crate) const TABS: [&str; 3] = [
    "mobile.explorer.tab.docs",
    "mobile.explorer.tab.collections",
    "mobile.explorer.tab.tags",
];

pub(crate) fn tabs(state: &MobileAppState) -> [(&'static str, &'static str, NavTarget); 3] {
    let locale = state.locale();
    let docs = Key::MobileAuthSearchGroupDocs.t(state.locale());
    [
        (TABS[0], docs, NavTarget::AllDocs),
        (
            TABS[1],
            Key::MobileShellCollections.t(locale),
            NavTarget::Collection(String::new()),
        ),
        (
            TABS[2],
            Key::MobileShellTags.t(locale),
            NavTarget::Tag(String::new()),
        ),
    ]
}

/// The `AllDocsHeader` of the `Docs`, `Collections`, and `Tags` lists: one 44 px bar with the
/// tabs at their natural widths from the start edge, `20 px` apart.
pub(super) fn render_tabs(
    state: &MobileAppState,
    env: ExplorerEnv<'_>,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let palette = env.palette;
    let mut row = row_dir(env.dir)
        .id("mobile.explorer.header")
        .snapshot(
            ui::snap_id!("mobile.explorer.header"),
            Some("mobile.shell.root"),
        )
        .w_full()
        .h(px(crate::explorer_model::EXPLORER_TABS_H))
        .flex_shrink(0.0)
        .bg(palette.bg_canvas)
        .border_b(px(0.5))
        .border_color(palette.mobile_border)
        .px(px(16.0))
        .gap(px(EXPLORER_TAB_GAP));
    for (id, title, target) in tabs(state) {
        let selected = &target == crate::explorer_model::current_target(state);
        let mut tab = div()
            .id(id)
            .snapshot(ui::snap_id!("{id}"), Some("mobile.shell.root"))
            .relative()
            .flex_shrink(0.0)
            .h(relative(1.0))
            .flex()
            .items_center()
            .text_size(px(17.0))
            .text_color(if selected {
                palette.tab_active
            } else {
                palette.tab_default
            })
            .child(a11y_bounds_probe(id, env.a11y_bounds.clone()))
            .child(title)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.state
                    .navigate_target(target.clone(), Origin::Direct(DirectKind::AllDocs));
                cx.notify();
            }));
        if selected {
            tab = tab.font_weight(ui::FontWeight::SEMIBOLD).child(
                div()
                    .absolute()
                    .bottom(px(0.0))
                    .inset_s(px(0.0), env.dir)
                    .inset_e(px(0.0), env.dir)
                    .h(px(2.0))
                    .bg(palette.tab_indicator),
            );
        }
        row = row.child(tab);
    }
    row
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_cards(
    state: &MobileAppState,
    model: &ExplorerModel,
    scroll_y: f32,
    avail_h: f32,
    docs_top: f32,
    env: ExplorerEnv<'_>,
    mounted: &mut usize,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let column = || div().relative().flex_1().min_w(px(0.0)).h(relative(1.0));
    let mut col_cards = [Vec::new(), Vec::new()];
    for (col, card) in model.cards_in_view(scroll_y - docs_top, avail_h, 100.0) {
        let published = fully_visible(docs_top + card.top, card.height, scroll_y, avail_h);
        if let Some(el) = render_card(state, model, card, published, env, cx) {
            col_cards[col].push(el);
            *mounted += 1;
        }
    }
    let [left, right] = col_cards;
    row_dir(env.dir)
        .w_full()
        .h(px(model.cards_height()))
        .items_start()
        .gap(px(EXPLORER_CARD_GAP))
        .child(column().children(left))
        .child(column().children(right))
}

fn render_card(
    state: &MobileAppState,
    model: &ExplorerModel,
    card: &CardPlacement,
    published: bool,
    env: ExplorerEnv<'_>,
    cx: &mut Context<MobileShellView>,
) -> Option<ui::Stateful<ui::Div>> {
    use ui::prelude::FluentBuilder;

    let row = &model.rows[card.index];
    let RowAction::Doc(doc_id) = &row.action else {
        return None;
    };
    let workspace = state.active_workspace();
    let doc = workspace.doc(doc_id);
    let tag_ids = doc.map_or(&[][..], |d| d.tags.as_slice());
    let tags = workspace_tags(workspace, tag_ids);
    let meta = card.meta.get_or_init(|| CardRenderMeta {
        card_menu_id: ui::SharedString::from(format!("mobile.explorer.card_menu.{}", row.id)),
        updated_label: doc
            .and_then(|d| crate::state::stored_doc_time(d.updated_at_ms))
            .map(|time| {
                ui::SharedString::from(super::format_local_ms(time, state.utc_offset_minutes))
            }),
        body_preview: doc.map_or_else(ui::SharedString::default, |d| {
            ui::SharedString::from(d.body_preview.as_str())
        }),
    });
    let doc_id = doc_id.clone();
    let writable = state.can_write_doc(state.active_workspace_id(), &doc_id);
    let actions_id = &meta.card_menu_id;
    let menu = writable.then(|| {
        let trigger = actions_id.clone();
        let doc_id = doc_id.clone();
        div()
            .id(actions_id.clone())
            .when(published, |el| {
                el.snapshot(
                    ui::snap_id!("{actions_id}"),
                    Some("mobile.explorer.scroll_viewport"),
                )
            })
            .absolute()
            .top(px(0.0))
            .inset_e(px(0.0), env.dir)
            .size(px(44.0))
            .flex()
            .items_center()
            .justify_center()
            .child(a11y_bounds_probe_clipped(
                actions_id.clone(),
                env.a11y_bounds.clone(),
            ))
            .child(
                svg()
                    .data(icons::MORE_HORIZONTAL.svg.as_bytes())
                    .size(px(18.0))
                    .text_color(env.palette.icon_primary),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let now = this.now_ms(cx);
                this.state.open_explorer_doc_actions(&doc_id, &trigger, now);
                cx.notify();
            }))
    });
    let palette = env.palette;
    Some(
        div()
            .id(row.id.clone())
            .when(published, |el| {
                el.snapshot(
                    ui::snap_id!("{}", row.id),
                    Some("mobile.explorer.scroll_viewport"),
                )
                .when_some(meta.updated_label.as_deref(), |el, label| {
                    el.snapshot_text(label)
                })
            })
            .absolute()
            .top(px(card.top))
            .w(relative(1.0))
            .h(px(card.height))
            .rounded(px(12.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_surface)
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(a11y_bounds_probe_clipped_border(
                row.id.clone(),
                env.a11y_bounds.clone(),
                1.0,
            ))
            .child(
                div()
                    .w_full()
                    .when(writable, |el| el.pe(px(30.0), env.dir))
                    .line_clamp(2)
                    .text_ellipsis()
                    .font_weight(ui::FontWeight::SEMIBOLD)
                    .text_size(px(14.0))
                    .align_start_for(env.dir)
                    .child(row.label.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .line_clamp(card.preview_lines)
                    .text_ellipsis()
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .align_start_for(env.dir)
                    .child(meta.body_preview.clone()),
            )
            .children(meta.updated_label.clone().map(|label| {
                div()
                    .truncate()
                    .text_size(px(11.0))
                    .text_color(palette.text_secondary)
                    .align_start_for(env.dir)
                    .child(label)
            }))
            .children(doc_tags_row(tags, palette, env.dir))
            .children(menu)
            .on_click(cx.listener(move |this, _, _, cx| {
                let now = this.now_ms(cx);
                if this.workspace_bridge.is_none() || !this.open_doc_action(&doc_id, now as i64) {
                    // A cold page needs a route before the host can hydrate it.
                    this.state
                        .open_doc(&doc_id, Origin::Direct(DirectKind::AllDocs));
                }
                cx.notify();
            })),
    )
}

pub(crate) const MENU_FAVORITE: &str = "mobile.sheet.explorer_doc.favorite";
pub(crate) const MENU_DUPLICATE: &str = "mobile.sheet.explorer_doc.duplicate";
pub(crate) const MENU_TRASH: &str = "mobile.sheet.explorer_doc.trash";

impl MobileAppState {
    pub(crate) fn open_explorer_doc_actions(&mut self, doc: &str, trigger: &str, now: f64) -> bool {
        let ws = self.active_workspace();
        if !self.can_write_doc(&ws.scope.workspace_id, doc)
            || ws.doc(doc).is_none_or(|doc| doc.trashed)
        {
            return false;
        }
        self.home.explorer_action_doc = Some(doc.to_string());
        self.open_sheet_from(MobileSheet::ExplorerDocActions, Some(trigger), now);
        true
    }
}

pub(crate) fn menu_actions(
    state: &MobileAppState,
) -> [(&'static str, &'static str, ui_tokens::IconDef); 3] {
    let locale = state.locale();
    let starred = state
        .home
        .explorer_action_doc
        .as_deref()
        .and_then(|id| state.doc_by_id(id))
        .is_some_and(|doc| doc.is_favorite);
    [
        (
            MENU_FAVORITE,
            if starred {
                Key::MobileShellRemoveFromFavorites.t(locale)
            } else {
                Key::MobileShellAddToFavorites.t(locale)
            },
            if starred {
                icons::FAVORITED
            } else {
                icons::FAVORITE
            },
        ),
        (
            MENU_DUPLICATE,
            Key::MobileShellDuplicateDoc.t(locale),
            icons::DUPLICATE,
        ),
        (
            MENU_TRASH,
            Key::MobileShellMoveToTrash.t(locale),
            icons::DELETE,
        ),
    ]
}

pub(super) fn render_menu(
    state: &MobileAppState,
    env: ExplorerEnv<'_>,
    accepts_input: bool,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let palette = env.palette;
    let mut list = div()
        .w_full()
        .rounded(px(10.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();
    for (idx, (id, label, icon)) in menu_actions(state).into_iter().enumerate() {
        if id == MENU_TRASH {
            list = list.child(
                div()
                    .w_full()
                    .h(px(8.0))
                    .flex_shrink(0.0)
                    .bg(palette.bg_pill)
                    .border_t(px(1.0))
                    .border_b(px(1.0))
                    .border_color(palette.border),
            );
        } else if idx > 0 {
            list = list.child(
                div()
                    .w_full()
                    .h(px(1.0))
                    .flex_shrink(0.0)
                    .bg(palette.border),
            );
        }
        let text_color = if id == MENU_TRASH {
            palette.danger
        } else {
            palette.text_primary
        };
        let icon_color = if id == MENU_TRASH {
            palette.danger
        } else if icon == icons::FAVORITED {
            palette.accent
        } else {
            palette.icon_primary
        };
        let mut row = row_dir(env.dir)
            .id(id)
            .snapshot(ui::snap_id!("{id}"), Some("mobile.sheet.panel"))
            .relative()
            .w_full()
            .h(px(44.0))
            .flex_shrink(0.0)
            .ps(px(14.0), env.dir)
            .pe(px(14.0), env.dir)
            .gap(px(10.0))
            .child(a11y_bounds_probe(id, env.a11y_bounds.clone()))
            .child(
                svg()
                    .data(icon.svg.as_bytes())
                    .size(px(18.0))
                    .flex_shrink(0.0)
                    .text_color(icon_color),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(14.0))
                    .text_color(text_color)
                    .align_start_for(env.dir)
                    .child(label),
            );
        if accepts_input {
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let now = this.now_ms(cx);
                this.perform_explorer_menu_action(id, now);
                cx.notify();
            }));
        }
        list = list.child(row);
    }
    list
}

impl MobileShellView {
    pub(super) fn perform_explorer_menu_action(&mut self, id: &str, now: f64) -> bool {
        use blocksuite_playground_doc::{
            refs::extract_outbound_doc_refs, session::PageDocSession, try_random_client_id,
        };

        let Some(doc_id) = self.state.home.explorer_action_doc.clone() else {
            return false;
        };
        let ws_id = self.state.active_workspace_id().to_string();
        if self.state.active_sheet != MobileSheet::ExplorerDocActions
            || !self.state.can_write_doc(&ws_id, &doc_id)
        {
            return false;
        }
        match id {
            MENU_FAVORITE => {
                let changed = self.toggle_favorite_action(&ws_id, &doc_id, now);
                self.state.close_sheet(now);
                changed
            }
            MENU_TRASH => {
                let trigger = self.state.sheet_trigger_a11y_id.clone();
                self.state
                    .request_trash_doc_scoped(&ws_id, &doc_id, trigger.as_deref(), now)
            }
            MENU_DUPLICATE => {
                let result = (|| {
                    let ws = self.state.active_workspace();
                    let mut doc = ws.doc(&doc_id)?.clone();
                    let seed = try_random_client_id().ok()?;
                    let id = format!("doc-{seed:x}");
                    if ws.doc(&id).is_some() || doc.trashed {
                        return None;
                    }
                    let bytes = if let Some(bytes) = ws.doc_crdt_updates().get(&doc_id) {
                        bytes.clone()
                    } else if let Some(bridge) = &self.workspace_bridge {
                        let mut bridge = bridge.lock().unwrap_or_else(|err| err.into_inner());
                        if bridge.session().space_id() != ws_id {
                            return None;
                        }
                        bridge
                            .session_mut()
                            .open_document(&doc_id)
                            .ok()?
                            .encode_update_v1()
                            .ok()?
                    } else {
                        let mut source =
                            playground::room_client::DocState::new(&ws_id, seed).ok()?;
                        super::page_editor::load_doc_into_playground_state(
                            &mut source,
                            &ws_id,
                            &doc,
                            None,
                        );
                        source.workspace.page(&doc_id)?.encode_update_v1().ok()?
                    };
                    let mut copy = PageDocSession::new(&id, try_random_client_id().ok()?).ok()?;
                    copy.apply_remote_update_v1(&bytes).ok()?;
                    let snapshot = copy.read_page_snapshot().ok()?;
                    let root = snapshot.root.as_ref()?;
                    let edges = extract_outbound_doc_refs(&snapshot);
                    let locale = self.state.locale();
                    let title = affine_i18n::mobile_shell_copy_doc_title(
                        locale,
                        &doc.display_title(locale),
                    );
                    let now_ms = self.doc_edit_time_ms(now);
                    let updated_ms = ws
                        .docs()
                        .iter()
                        .map(|doc| doc.updated_at_ms)
                        .max()
                        .unwrap_or(now_ms)
                        .saturating_add(1)
                        .max(now_ms);
                    copy.set_block_title_text(&root.id, &title, now_ms as u64)
                        .ok()?;
                    if let Some(bridge) = &self.workspace_bridge {
                        let mut bridge = bridge.lock().unwrap_or_else(|err| err.into_inner());
                        return bridge
                            .duplicate_document(&mut self.state, &doc_id, &title, &copy, updated_ms)
                            .ok()?
                            .then_some(());
                    }
                    let update = copy.encode_update_v1().ok()?;
                    doc.id.clone_from(&id);
                    doc.title = title;
                    doc.updated_date_ms = Some(updated_ms);
                    doc.updated_at_ms = updated_ms;
                    doc.outgoing_edges = edges;
                    doc.is_favorite = false;
                    doc.journal_date = None;
                    doc.tags.clear();
                    doc.clock = 1;
                    let ws = self.state.active_workspace_mut();
                    ws.link_graph
                        .replace_edges(&id, doc.outgoing_edges.clone(), doc.clock);
                    ws.docs_mut().insert(0, doc);
                    ws.doc_created_ms.insert(id.clone(), updated_ms);
                    ws.set_doc_crdt_update(&id, update);
                    ws.summary.doc_count = ws.active_doc_count();
                    Some(())
                })();
                if result.is_some() {
                    self.state.close_sheet(now);
                }
                result.is_some()
            }
            _ => false,
        }
    }
}

impl MobileShellView {
    pub(super) fn update_explorer_swipe(&mut self, window: &mut ui::Window, now: f64) {
        use ui::{ScrollAxis, TouchGesture};
        if self.state.route != crate::state::MobileRoute::Explorer
            || self.state.active_sheet != MobileSheet::None
        {
            self.card_swipe = None;
            return;
        }
        let rtl = self.state.locale().is_rtl();
        let card_at = |view: &Self, position: ui::Point<ui::Pixels>| {
            let x = f32::from(position.x);
            let y = f32::from(position.y);
            view.published_a11y_tree.nodes.values().find_map(|node| {
                let raw = node.id.strip_prefix("mobile.explorer.doc.")?;
                let (workspace, doc) = crate::decode_scoped_doc_target(raw)?;
                let bounds = node.bounds;
                (workspace == view.state.active_workspace_id()
                    && view.state.can_write_doc(workspace, doc)
                    && x >= bounds.x
                    && x <= bounds.x + bounds.width
                    && y >= bounds.y
                    && y <= bounds.y + bounds.height)
                    .then(|| {
                        (
                            doc.to_owned(),
                            format!("mobile.explorer.card_menu.{}", node.id),
                        )
                    })
            })
        };
        for gesture in window.take_touch_gestures() {
            match gesture {
                TouchGesture::PanStart {
                    origin,
                    axis: Some(ScrollAxis::Horizontal),
                } => {
                    let x = f32::from(origin.x);
                    if x < 24.0 || x > f32::from(window.viewport_size().width) - 24.0 {
                        continue;
                    }
                    self.card_swipe =
                        card_at(self, origin).map(|(doc, trigger)| (doc, trigger, origin.x));
                }
                TouchGesture::LongPress { position } => {
                    if let Some((doc, trigger)) = card_at(self, position)
                        && self.state.open_explorer_doc_actions(&doc, &trigger, now)
                    {
                        self.play_haptic(1);
                    }
                }
                TouchGesture::PanEnd {
                    position,
                    cancelled,
                    ..
                } => {
                    if let Some((doc, trigger, start)) = self.card_swipe.take() {
                        let delta = f32::from(position.x - start);
                        if !cancelled && (if rtl { delta } else { -delta }) >= 44.0 {
                            if self.state.active_workspace_id()
                                == crate::decode_scoped_doc_target(trigger.trim_start_matches(
                                    "mobile.explorer.card_menu.mobile.explorer.doc.",
                                ))
                                .map_or("", |(ws, _)| ws)
                                && self.state.open_explorer_doc_actions(&doc, &trigger, now)
                            {
                                self.play_haptic(1);
                            }
                        }
                    }
                }
                TouchGesture::PinchStart { .. } => self.card_swipe = None,
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use ui::{Application, HeadlessPlatform, audit_frame_snapshot, prelude::*};
    use ui_tokens::ThemeMode;

    use super::{MENU_DUPLICATE, MENU_FAVORITE, MENU_TRASH};
    use crate::{
        Locale, MobileTab, register_mobile_fonts, seed_showcase_state, views::MobileShellView,
    };

    #[test]
    fn explorer_doc_actions_menu_draws_visible_icons_and_grouped_separator() {
        for (mode, favorited) in [
            (ThemeMode::Light, false),
            (ThemeMode::Light, true),
            (ThemeMode::Dark, false),
            (ThemeMode::Dark, true),
        ] {
            let mut state = seed_showcase_state(Locale::En, mode, "2026-11-25");
            state
                .active_workspace_mut()
                .doc_mut("doc-arch")
                .unwrap()
                .is_favorite = favorited;
            state.switch_tab(MobileTab::Explorer, 0.0);
            assert!(state.open_explorer_doc_actions(
                "doc-arch",
                "mobile.explorer.card_menu.mobile.explorer.doc.14:ws-mobile-rustdoc-arch",
                0.0,
            ));
            state.settle_animations(500.0);

            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let slot = Rc::new(RefCell::new(None));
            let win_slot = slot.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                register_mobile_fonts(cx).unwrap();
                let wh = cx
                    .open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(|cx| MobileShellView::new(state, cx))
                    })
                    .unwrap();
                *win_slot.borrow_mut() = Some(wh);
            });
            let win = slot.borrow_mut().take().unwrap();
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
                "{mode:?} favorited={favorited}: {violations:?}"
            );

            let fav_rect = snap.elements[MENU_FAVORITE].bounds;
            let dup_rect = snap.elements[MENU_DUPLICATE].bounds;
            let trash_rect = snap.elements[MENU_TRASH].bounds;
            assert!(
                trash_rect.y - dup_rect.bottom() >= 7.5,
                "expected grouped separator before Move to Trash ({:?} vs {:?})",
                dup_rect,
                trash_rect
            );
            assert!(
                dup_rect.y - fav_rect.bottom() >= 0.5 && dup_rect.y - fav_rect.bottom() <= 2.0,
                "expected 1px divider between Favorite and Duplicate"
            );

            for id in [MENU_FAVORITE, MENU_DUPLICATE, MENU_TRASH] {
                let rect = snap.elements[id].bounds;
                let bg = img
                    .get_pixel((rect.x + 4.0) as u32, (rect.y + 4.0) as u32)
                    .0;
                let x0 = (rect.x + 14.0).round() as u32;
                let y0 = (rect.center_y() - 9.0).round() as u32;
                let mut ink = 0usize;
                let mut accent_or_danger_ink = 0usize;
                for dy in 0..18_u32 {
                    for dx in 0..18_u32 {
                        let px = img.get_pixel(x0 + dx, y0 + dy).0;
                        let diff = [0, 1, 2]
                            .into_iter()
                            .map(|c| px[c].abs_diff(bg[c]))
                            .max()
                            .unwrap_or(0);
                        if diff >= 24 {
                            ink += 1;
                            if id == MENU_TRASH && px[0] > px[1].saturating_add(30) {
                                accent_or_danger_ink += 1;
                            } else if id == MENU_FAVORITE
                                && favorited
                                && px[2] > px[0].saturating_add(30)
                            {
                                accent_or_danger_ink += 1;
                            }
                        }
                    }
                }
                assert!(
                    ink >= 24,
                    "{mode:?} favorited={favorited}: `{id}` icon must paint visible pixels (ink={ink})"
                );
                if id == MENU_TRASH || (id == MENU_FAVORITE && favorited) {
                    assert!(
                        accent_or_danger_ink >= 16,
                        "{mode:?} favorited={favorited}: `{id}` icon must use danger/accent tint (tinted={accent_or_danger_ink})"
                    );
                }
            }
        }
    }
}
