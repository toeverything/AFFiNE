//! All Docs cards and document actions.

use affine_client::{DirectKind, NavTarget, Origin};
use affine_i18n::Key;
use ui::{
    Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    div, px, relative, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    Locale,
    a11y::{a11y_bounds_probe_clipped, a11y_bounds_probe_clipped_border},
    explorer_model::{
        CARD_BORDER, CARD_CONTENT_GAP, CARD_DATE_LINE_H, CARD_PADDING, CARD_PREVIEW_LINE_H,
        CARD_TAG_GAP, CARD_TAG_ROW_H, CARD_TITLE_LINE_H, CARD_TITLE_LINES, CardPlacement,
        CardRenderMeta, EXPLORER_CARD_GAP, EXPLORER_TAB_GAP, ExplorerModel, RowAction,
        fully_visible,
    },
    state::{MobileAppState, MobileSheet},
};

use super::{
    MobileFlexExt, MobileShellView, a11y_bounds_probe, doc_card::tag_stack_item,
    explorer_rows::ExplorerEnv, row_dir,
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

/// Start padding of the `AllDocsHeader`, and its end padding without the `⋯`.
pub(crate) const EXPLORER_TABS_PAD: f32 = 16.0;

/// End padding of the tabs: the `Docs` tab keeps the `⋯` target and its inset free.
pub(crate) fn tabs_end_inset(state: &MobileAppState) -> f32 {
    if crate::explorer_model::current_target(state) == &NavTarget::AllDocs {
        DOCS_MORE_BTN_INSET_E + 44.0
    } else {
        EXPLORER_TABS_PAD
    }
}

/// The `AllDocsHeader` of the `Docs`, `Collections`, and `Tags` lists: one 44 px bar with the
/// tabs at their natural widths from the start edge, `20 px` apart, and the `⋯` of the `Docs`
/// menu at the end of the `Docs` tab. When the tabs are wider than the bar, the long ones
/// (`tab_shrinks`) shrink in proportion to their widths and end their labels with an ellipsis,
/// so no tab runs under the `⋯` and a short last tab keeps its label.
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
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .relative()
        .w_full()
        .h(px(crate::explorer_model::EXPLORER_TABS_H))
        .flex_shrink(0.0)
        .bg(palette.bg_canvas)
        .border_b(px(0.5))
        .border_color(palette.mobile_border)
        .ps(px(EXPLORER_TABS_PAD), env.dir)
        .pe(px(tabs_end_inset(state)), env.dir)
        .gap(px(EXPLORER_TAB_GAP));
    for (id, title, target) in tabs(state) {
        let selected = &target == crate::explorer_model::current_target(state);
        let mut tab = div()
            .id(id)
            .snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.shell.root")),
            )
            .relative()
            .min_w(px(0.0))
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
            .child(div().min_w(px(0.0)).truncate().child(title))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.state
                    .navigate_target(target.clone(), Origin::Direct(DirectKind::AllDocs));
                cx.notify();
            }));
        if !crate::explorer_model::tab_shrinks(title) {
            tab = tab.flex_shrink(0.0);
        }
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
    if crate::explorer_model::current_target(state) == &NavTarget::AllDocs {
        row = row.child(docs_more_button(env, cx));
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
    workspace.want_preview(doc_id);
    let meta = card.meta.get_or_init(|| {
        let doc = workspace.doc(doc_id);
        CardRenderMeta {
            card_menu_id: ui::SharedString::from(format!("mobile.explorer.card_menu.{}", row.id)),
            updated_label: doc
                .and_then(|d| crate::state::stored_doc_time(d.updated_at_ms))
                .map(|time| {
                    ui::SharedString::from(super::format_local_ms(time, state.utc_offset_minutes))
                }),
            body_preview: doc.map_or_else(ui::SharedString::default, |d| {
                ui::SharedString::from(d.body_preview.as_str())
            }),
            tags: doc.map_or_else(Box::default, |doc| {
                model.tag_order.ordered(&doc.tags).into_boxed_slice()
            }),
        }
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
                    Some(ui::snap_id!("mobile.explorer.scroll_viewport")),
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
    let tags = (!meta.tags.is_empty()).then(|| {
        let tag_row = || {
            row_dir(env.dir)
                .w_full()
                .h(px(CARD_TAG_ROW_H))
                .gap(px(CARD_TAG_GAP))
        };
        let pill = |&index: &usize| {
            let (id, name) = &workspace.tags[index];
            let color = palette.tag_dot_color(workspace.tag_colors.get(id).map(String::as_str));
            tag_stack_item(name.as_str(), Some(color), palette, env.dir)
                .min_w(px(50.0))
                .px(px(5.0))
        };
        let first_row = tag_row().children(meta.tags.iter().take(2).map(pill));
        if meta.tags.len() <= 2 {
            return first_row.flex_shrink(0.0);
        }
        let last_row = tag_row().child(pill(&meta.tags[2]));
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(CARD_TAG_GAP))
            .flex_shrink(0.0)
            .child(first_row)
            .child(match meta.tags.len() {
                3 => last_row,
                4 => last_row.child(pill(&meta.tags[3])),
                count => last_row.child(
                    tag_stack_item(
                        format!("+{} {}", count - 3, Key::MobileShellTags.t(state.locale())),
                        None,
                        palette,
                        env.dir,
                    )
                    .px(px(5.0)),
                ),
            })
    });
    Some(
        div()
            .id(row.id.clone())
            .when(published, |el| {
                el.snapshot(
                    ui::snap_id!("{}", row.id),
                    Some(ui::snap_id!("mobile.explorer.scroll_viewport")),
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
            .border(px(CARD_BORDER))
            .border_color(palette.border)
            .bg(palette.bg_surface)
            .p(px(CARD_PADDING))
            .flex()
            .flex_col()
            .gap(px(CARD_CONTENT_GAP))
            .child(a11y_bounds_probe_clipped_border(
                row.id.clone(),
                env.a11y_bounds.clone(),
                CARD_BORDER,
            ))
            .child(
                div()
                    .w_full()
                    .flex_shrink(0.0)
                    .when(writable, |el| el.pe(px(30.0), env.dir))
                    .line_clamp(CARD_TITLE_LINES)
                    .text_ellipsis()
                    .font_weight(ui::FontWeight::SEMIBOLD)
                    .text_size(px(14.0))
                    .line_height(px(CARD_TITLE_LINE_H))
                    .align_start_for(env.dir)
                    .child(row.label.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(card.preview_lines as f32 * CARD_PREVIEW_LINE_H))
                    .overflow_hidden()
                    .line_clamp(card.preview_lines)
                    .text_ellipsis()
                    .text_size(px(12.0))
                    .line_height(px(CARD_PREVIEW_LINE_H))
                    .text_color(palette.text_secondary)
                    .align_start_for(env.dir)
                    .child(meta.body_preview.clone()),
            )
            .children(meta.updated_label.clone().map(|label| {
                div()
                    .flex_shrink(0.0)
                    .truncate()
                    .text_size(px(11.0))
                    .line_height(px(CARD_DATE_LINE_H))
                    .text_color(palette.text_secondary)
                    .align_start_for(env.dir)
                    .child(label)
            }))
            .children(tags)
            .when(writable, |el| {
                el.child(super::touch_strokes::stroke_claim_overlay(
                    |state| {
                        state.route == crate::state::MobileRoute::Explorer
                            && state.active_sheet == MobileSheet::None
                    },
                    |this, stroke| this.card_strokes.claim(stroke),
                    cx,
                ))
            })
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

pub(crate) fn menu_actions(state: &MobileAppState) -> [MenuItem; 3] {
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
                Key::ShellWorkbenchRemoveFromFavourites.t(locale)
            } else {
                Key::ShellWorkbenchAddToFavourites.t(locale)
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

/// Menu item: accessibility ID, label, and icon.
pub(crate) type MenuItem = (&'static str, &'static str, ui_tokens::IconDef);

/// The rows of a menu sheet: `MENU_TRASH` is a danger row after a group separator, and each
/// tap calls `perform` with the item ID.
pub(super) fn render_menu(
    items: &[MenuItem],
    perform: fn(&mut MobileShellView, &str, f64) -> bool,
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
    for (idx, &(id, label, icon)) in items.iter().enumerate() {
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
            .snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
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
                perform(this, id, now);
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
                #[cfg(not(target_family = "wasm"))]
                if self.connection.is_some()
                    && self
                        .state
                        .active_workspace()
                        .doc_crdt_revision(&doc_id)
                        .is_none()
                    && !self.is_connected_page_ready(&doc_id)
                {
                    let source = doc_id.clone();
                    self.after_connected_page(&doc_id, move |shell, now| {
                        if shell.state.home.explorer_action_doc.as_ref() == Some(&source) {
                            shell.perform_explorer_menu_action(MENU_DUPLICATE, now);
                        }
                    });
                    return false;
                }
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
                        super::page_content::first_page_update(&ws_id, &doc)?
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
            self.card_strokes.clear();
            return;
        }
        let rtl = self.state.locale().is_rtl();
        let viewport_w = f32::from(window.viewport_size().width);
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
        let mut strokes = std::mem::take(&mut self.card_strokes);
        strokes.drain_where(window, |_, gesture| match gesture {
            TouchGesture::PanStart {
                origin,
                axis: Some(ScrollAxis::Horizontal),
            } => {
                let x = f32::from(origin.x);
                if x < 24.0 || x > viewport_w - 24.0 {
                    return false;
                }
                self.card_swipe =
                    card_at(self, origin).map(|(doc, trigger)| (doc, trigger, origin.x));
                self.card_swipe.is_some()
            }
            TouchGesture::PanStart { .. } | TouchGesture::PinchStart { .. } => {
                self.card_swipe = None;
                false
            }
            TouchGesture::LongPress { position } => {
                if let Some((doc, trigger)) = card_at(self, position)
                    && self.state.open_explorer_doc_actions(&doc, &trigger, now)
                {
                    self.play_haptic(1);
                }
                true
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
                true
            }
            _ => true,
        });
        self.card_strokes = strokes;
    }
}

/// Accessibility and snapshot ID of the `⋯` of the `Docs` tab.
pub(crate) const DOCS_MORE_BTN: &str = "mobile.explorer.more_btn";
/// End inset of the 44 px target, so its 20 px icon sits 18 px from the end edge as the 24 px
/// `IconButton` at the end of the 16 px padding of the header does.
pub(crate) const DOCS_MORE_BTN_INSET_E: f32 = 6.0;
/// Accessibility and snapshot ID of `Trash` in the `Docs` menu.
pub(crate) const DOCS_MENU_TRASH: &str = "mobile.sheet.explorer_menu.trash";

/// The `⋯` of the `Docs` tab, at the end of the `AllDocsHeader` (a 20 px `IconButton` 16 px
/// from the end edge, in a 44 px target).
pub(super) fn docs_more_button(
    env: ExplorerEnv<'_>,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    div()
        .id(DOCS_MORE_BTN)
        .snapshot(
            ui::snap_id!("{DOCS_MORE_BTN}"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .absolute()
        .top(px(0.0))
        .inset_e(px(DOCS_MORE_BTN_INSET_E), env.dir)
        .size(px(44.0))
        .flex()
        .items_center()
        .justify_center()
        .on_click(cx.listener(|this, _, _, cx| {
            let now = this.now_ms(cx);
            this.state
                .open_sheet_from(MobileSheet::ExplorerMenu, Some(DOCS_MORE_BTN), now);
            cx.notify();
        }))
        .child(a11y_bounds_probe(DOCS_MORE_BTN, env.a11y_bounds.clone()))
        .child(
            svg()
                .data(icons::MORE_HORIZONTAL.svg.as_bytes())
                .size(px(20.0))
                .text_color(env.palette.icon_primary),
        )
}

/// The items of the `Docs` menu.
pub(crate) fn docs_menu_actions(locale: Locale) -> [MenuItem; 1] {
    [(
        DOCS_MENU_TRASH,
        Key::MobileShellTrash.t(locale),
        icons::DELETE,
    )]
}

impl MobileShellView {
    /// Run the `Docs` menu item `id`: `Trash` closes the menu and opens the trash list.
    pub(crate) fn perform_docs_menu_action(&mut self, id: &str, now: f64) -> bool {
        if self.state.active_sheet != MobileSheet::ExplorerMenu || id != DOCS_MENU_TRASH {
            return false;
        }
        self.state.close_sheet(now);
        self.state
            .navigate_target(NavTarget::Trash, Origin::Direct(DirectKind::AllDocs));
        true
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use ui::{Application, HeadlessPlatform, audit_frame_snapshot, prelude::*, px};
    use ui_tokens::ThemeMode;

    use super::{MENU_DUPLICATE, MENU_FAVORITE, MENU_TRASH};
    use crate::{
        Locale, MobileRoute, MobileTab, register_mobile_fonts, seed_showcase_state,
        views::MobileShellView,
    };

    #[test]
    fn explorer_journal_cards_and_drilldowns_share_localized_titles_and_visibility() {
        let node_id = "mobile.explorer.doc.14:ws-mobile-rustdoc-journal";
        for (locale, title) in [
            (Locale::En, "Dec 12, 2026"),
            (Locale::ZhHans, "2026年12月12日"),
        ] {
            let mut state = seed_showcase_state(locale, ThemeMode::Light, "2026-12-12");
            let ws = state.active_workspace_mut();
            let mut collection = ws.collections[0].clone();
            collection.id = "journal-test".into();
            collection.doc_ids = vec!["doc-journal".into()];
            ws.collections.push(collection);
            let doc = ws.doc_mut("doc-journal").unwrap();
            doc.title = "Stored title".into();
            doc.body_preview.clear();
            doc.tags = vec!["rust".into()];
            state.switch_tab(MobileTab::Explorer, 0.0);
            for (journal_date, updated_date_ms, label) in [
                (Some("2026-12-12"), Some(1_797_033_600_000), Some(title)),
                (Some("2026-12-12"), None, None),
                (Some(""), None, Some("Stored title")),
            ] {
                let doc = state.active_workspace_mut().doc_mut("doc-journal").unwrap();
                doc.journal_date = journal_date.map(String::from);
                doc.updated_date_ms = updated_date_ms;
                for target in [
                    affine_client::NavTarget::AllDocs,
                    affine_client::NavTarget::Collection("journal-test".into()),
                    affine_client::NavTarget::Tag("rust".into()),
                ] {
                    state.navigate_target(
                        target,
                        affine_client::Origin::Direct(affine_client::DirectKind::AllDocs),
                    );
                    let tree = crate::build_accessibility_tree(&mut state, 390.0, 844.0);
                    assert_eq!(
                        tree.nodes.get(node_id).map(|node| node.name.as_str()),
                        label
                    );
                }
            }
        }
    }

    #[test]
    fn explorer_card_preview_paints_and_remains_clickable_after_scroll() {
        let cases = [
            (390, Locale::En, "Journal 2026-12-09", "Cedar", true, false),
            (390, Locale::En, "Journal 2026-12-09", "Cedar", false, false),
            (
                320,
                Locale::ZhHans,
                "离线同步与文档编辑历史记录归档",
                "雪松",
                true,
                true,
            ),
        ];
        for (width, locale, title, preview, tagged, read_only) in cases {
            let mut state = seed_showcase_state(locale, ThemeMode::Light, "2026-12-12");
            let workspace = state.active_workspace_mut();
            workspace.catalog_read_only = read_only;
            workspace.tag_colors.insert("rust".into(), "#3ba46c".into());
            let doc = workspace.doc_mut("doc-arch").unwrap();
            doc.title = title.into();
            doc.body_preview = preview.into();
            doc.updated_date_ms = Some(1_765_270_800_000);
            doc.updated_at_ms = 1_765_270_800_000;
            doc.tags = if tagged {
                vec!["rust".into()]
            } else {
                Vec::new()
            };
            let mut extra = doc.clone();
            extra.updated_at_ms -= 1;
            extra.updated_date_ms = Some(extra.updated_at_ms);
            workspace.docs_mut().extend((0..12).map(|index| {
                let mut extra = extra.clone();
                extra.id = format!("doc-card-{index}");
                extra
            }));
            state.switch_tab(MobileTab::Explorer, 0.0);

            let platform = HeadlessPlatform::new(width, 844, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let shell = app.update(|cx| {
                register_mobile_fonts(cx).unwrap();
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .unwrap()
            });
            let headless = &platform.windows()[0];
            let draw = || {
                headless.request_frame();
                platform.run_until_parked();
            };
            let id = "mobile.explorer.doc.14:ws-mobile-rustdoc-arch";
            let menu_id = format!("mobile.explorer.card_menu.{id}");
            let capture = || {
                app.update(|cx| {
                    shell
                        .update(cx, |view, window, _| {
                            let element = &window.frame_snapshot().elements[id];
                            let bounds = element.bounds;
                            let nodes = &view.published_a11y_tree().nodes;
                            let a11y = nodes[id].bounds;
                            assert_eq!(a11y.x, bounds.x);
                            assert_eq!(a11y.y, bounds.y);
                            assert_eq!(a11y.width, bounds.width);
                            assert_eq!(a11y.height, bounds.height);
                            assert_eq!(nodes.contains_key(&menu_id), !read_only);
                            (bounds, window.render_to_image().unwrap())
                        })
                        .unwrap()
                })
            };
            draw();
            let (card, with_preview) = capture();
            app.update(|cx| {
                shell
                    .update(cx, |view, _, cx| {
                        view.state
                            .active_workspace_mut()
                            .doc_mut("doc-arch")
                            .unwrap()
                            .body_preview
                            .clear();
                        cx.notify();
                    })
                    .unwrap();
            });
            draw();
            let (empty_card, without_preview) = capture();
            assert_eq!(card, empty_card);
            let ink = with_preview
                .enumerate_pixels()
                .filter(|(x, y, pixel)| {
                    card.contains_point(*x as f32, *y as f32)
                        && *pixel != without_preview.get_pixel(*x, *y)
                })
                .count();
            assert!(ink >= 20, "preview ink for {title} (tags={tagged}): {ink}");
            if tagged {
                let tag_ink = with_preview
                    .enumerate_pixels()
                    .filter(|(x, y, pixel)| {
                        card.contains_point(*x as f32, *y as f32)
                            && pixel.0[..3] == [0x3b, 0xa4, 0x6c]
                    })
                    .count();
                assert!(tag_ink >= 12, "tag ink for {title}: {tag_ink}");
            }

            let header_y = 44.0;
            let clipped = 24.0;
            headless.dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position: ui::point(px(card.x + 20.0), px(card.center_y())),
                delta: ui::ScrollDelta::Pixels(ui::point(px(0.0), px(header_y - card.y - clipped))),
                ..ui::ScrollEvent::default()
            }));
            draw();
            let bounds = app.update(|cx| {
                shell
                    .update(cx, |view, _, _| view.published_a11y_tree().nodes[id].bounds)
                    .unwrap()
            });
            assert_eq!(bounds.y, header_y);
            assert_eq!(bounds.height, card.height - clipped);
            headless.simulate_click(ui::point(
                px(bounds.x + 20.0),
                px(bounds.y + bounds.height - 8.0),
            ));
            app.update(|cx| {
                shell
                    .update(cx, |view, _, _| {
                        assert_eq!(view.state.route, MobileRoute::Page("doc-arch".into()));
                    })
                    .unwrap();
            });
        }
    }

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

    #[test]
    fn explorer_card_swipe_claims_only_unoccluded_card_strokes() {
        use super::DOCS_MORE_BTN;
        use crate::{
            seed_showcase_state,
            state::{MobileRoute, MobileSheet},
        };
        use ui::{
            Application, HeadlessPlatform, PlatformInput, TouchEvent, TouchId, TouchPhase,
            WindowOptions, point, prelude::*,
        };
        use ui_tokens::ThemeMode;

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.route = MobileRoute::Explorer;
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let shell = app.update(|cx| {
            crate::register_mobile_fonts(cx).unwrap();
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| MobileShellView::new(state, cx))
            })
            .unwrap()
        });
        let win = platform.windows()[0].clone();
        win.request_frame();
        platform.run_until_parked();

        let (card_x, card_y) = app.update(|cx| {
            shell
                .read_with(cx, |view, _| {
                    let b = view
                        .published_a11y_tree
                        .nodes
                        .values()
                        .find(|n| n.id.starts_with("mobile.explorer.doc."))
                        .expect("explorer card must be published")
                        .bounds;
                    (b.x + b.width * 0.5, b.y + b.height * 0.5)
                })
                .unwrap()
        });

        let send = |id: u64, phase: TouchPhase, x: f32, y: f32| {
            win.dispatch_input(PlatformInput::Touch(TouchEvent {
                id: TouchId(id),
                phase,
                position: point(px(x), px(y)),
                predicted_position: None,
                force: None,
                timestamp_ms: None,
            }));
            platform.run_until_parked();
        };

        // 1. Vertical scroll gesture over card releases ownership so follow-up moves are not swallowed.
        send(1, TouchPhase::Started, card_x, card_y);
        send(1, TouchPhase::Moved, card_x, card_y - 80.0);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    view.update_explorer_swipe(window, 100.0);
                    assert_eq!(view.state.active_sheet, MobileSheet::None);
                    assert!(
                        view.card_strokes.is_empty(),
                        "vertical scroll gesture over explorer card must release stroke ownership"
                    );
                })
                .unwrap();
        });
        send(1, TouchPhase::Moved, card_x, card_y - 120.0);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    view.update_explorer_swipe(window, 110.0);
                    assert!(
                        !window.take_touch_gestures().is_empty(),
                        "follow-up vertical scroll gesture over explorer card must not be swallowed"
                    );
                })
                .unwrap();
        });
        send(1, TouchPhase::Ended, card_x, card_y - 120.0);
        app.update(|cx| {
            shell
                .update(cx, |_, window, _| {
                    window.take_touch_gestures();
                })
                .unwrap();
        });

        // 2. When a menu/sheet covers Explorer, card does not claim touches or pierce through.
        app.update(|cx| {
            shell
                .update(cx, |view, _, cx| {
                    view.state.open_sheet_from(
                        MobileSheet::ExplorerMenu,
                        Some(DOCS_MORE_BTN),
                        120.0,
                    );
                    view.state.settle_animations(1_000.0);
                    cx.notify();
                })
                .unwrap();
        });
        win.request_frame();
        platform.run_until_parked();
        send(2, TouchPhase::Started, card_x + 40.0, card_y);
        send(2, TouchPhase::Moved, card_x - 40.0, card_y);
        app.update(|cx| {
            shell
                .update(cx, |view, _, _| {
                    assert!(
                        view.card_strokes.is_empty(),
                        "occluded explorer card must not claim touch stroke under overlay"
                    );
                    assert_eq!(view.state.active_sheet, MobileSheet::ExplorerMenu);
                })
                .unwrap();
        });
        send(2, TouchPhase::Ended, card_x - 40.0, card_y);
        app.update(|cx| {
            shell
                .update(cx, |view, _, cx| {
                    view.state.close_sheet(1_100.0);
                    view.state.settle_animations(2_000.0);
                    cx.notify();
                })
                .unwrap();
        });
        win.request_frame();
        platform.run_until_parked();

        // 3. Unoccluded horizontal swipe on a writable card opens ExplorerDocActions and consumes stroke.
        send(3, TouchPhase::Started, card_x + 50.0, card_y);
        send(3, TouchPhase::Moved, card_x - 50.0, card_y);
        send(3, TouchPhase::Ended, card_x - 50.0, card_y);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    view.update_explorer_swipe(window, 2_100.0);
                    assert_eq!(view.state.active_sheet, MobileSheet::ExplorerDocActions);
                    assert!(window.take_touch_gestures().is_empty());
                })
                .unwrap();
        });
    }
}
