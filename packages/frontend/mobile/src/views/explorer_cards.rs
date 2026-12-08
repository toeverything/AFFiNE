//! All Docs cards and document actions.

use affine_client::{DirectKind, NavTarget, Origin};
use ui::{
    Context, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div, px,
    relative, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    a11y::{a11y_bounds_probe_clipped, a11y_bounds_probe_clipped_border},
    explorer_model::{
        CardPlacement, EXPLORER_CARD_GAP, EXPLORER_TAB_GAP, ExplorerModel, RowAction, fully_visible,
    },
    state::{MobileAppState, MobileSheet},
};

use super::{
    MobileFlexExt, MobileShellView, a11y_bounds_probe, explorer_rows::ExplorerEnv, row_dir,
};

pub(crate) const TABS: [&str; 3] = [
    "mobile.explorer.tab.docs",
    "mobile.explorer.tab.collections",
    "mobile.explorer.tab.tags",
];

pub(crate) fn tabs(state: &MobileAppState) -> [(&'static str, &'static str, NavTarget); 3] {
    let strings = state.locale().strings();
    let docs = crate::strings::auth_settings::AuthSettingsStrings::for_locale(state.locale())
        .search_group_docs;
    [
        (TABS[0], docs, NavTarget::AllDocs),
        (
            TABS[1],
            strings.collections,
            NavTarget::Collection(String::new()),
        ),
        (TABS[2], strings.tags, NavTarget::Tag(String::new())),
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
    let mut columns = [column(), column()];
    for (col, card) in model.cards_in_view(scroll_y - docs_top, avail_h, 100.0) {
        let published = fully_visible(docs_top + card.top, card.height, scroll_y, avail_h);
        if let Some(el) = render_card(state, model, card, published, env, cx) {
            columns[col] = std::mem::replace(&mut columns[col], column()).child(el);
            *mounted += 1;
        }
    }
    row_dir(env.dir)
        .w_full()
        .h(px(model.cards_height()))
        .items_start()
        .gap(px(EXPLORER_CARD_GAP))
        .children(columns)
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
    let doc_id = doc_id.clone();
    let writable = state.can_write_doc(state.active_workspace_id(), &doc_id);
    let actions_id = &row.card_menu_id;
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
            .id(row.element_id.clone())
            .when(published, |el| {
                el.snapshot(
                    ui::snap_id!("{}", row.id),
                    Some("mobile.explorer.scroll_viewport"),
                )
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
                row.element_id.clone(),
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
                    .child(row.label_shared.clone()),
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
                    .child(row.body_preview.clone()),
            )
            .children(row.updated_label.clone().map(|label| {
                div()
                    .truncate()
                    .text_size(px(11.0))
                    .text_color(palette.text_secondary)
                    .align_start_for(env.dir)
                    .child(label)
            }))
            .children((!row.tags_summary.is_empty()).then(|| {
                div()
                    .truncate()
                    .text_size(px(11.0))
                    .text_color(palette.accent)
                    .align_start_for(env.dir)
                    .child(row.tags_summary.clone())
            }))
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
    let strings = state.locale().strings();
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
                strings.remove_from_favorites
            } else {
                strings.add_to_favorites
            },
            if starred {
                icons::FAVORITED
            } else {
                icons::FAVORITE
            },
        ),
        (MENU_DUPLICATE, strings.duplicate_doc, icons::DUPLICATE),
        (MENU_TRASH, strings.move_to_trash, icons::DELETE),
    ]
}

pub(super) fn render_menu(
    state: &MobileAppState,
    env: ExplorerEnv<'_>,
    accepts_input: bool,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut list = div().w_full().flex().flex_col();
    for (id, label, icon) in menu_actions(state) {
        let mut row = row_dir(env.dir)
            .id(id)
            .snapshot(ui::snap_id!("{id}"), Some("mobile.sheet.panel"))
            .relative()
            .w_full()
            .h(px(44.0))
            .px(px(12.0))
            .gap(px(8.0))
            .text_color(if id == MENU_TRASH {
                env.palette.danger
            } else {
                env.palette.text_primary
            })
            .child(a11y_bounds_probe(id, env.a11y_bounds.clone()))
            .child(svg().data(icon.svg.as_bytes()).size(px(18.0)))
            .child(label);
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
                    let title = self
                        .state
                        .locale()
                        .strings()
                        .copy_doc_title
                        .replace("{title}", &doc.display_title(self.state.locale()));
                    let now_ms = super::journal_day_start_ms(&self.state.today_date)
                        .saturating_add(now.max(0.0) as i64);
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
        let rtl = self.state.locale().direction().is_rtl();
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
