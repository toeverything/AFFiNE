use affine_client::{DirectKind, NavTarget, Origin};
use affine_i18n::Key;
use ui::{
    Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    Locale,
    state::{MobileAppState, MobileSheet},
};

use super::{ExplorerEnv, MobileFlexExt, MobileShellView, a11y_bounds_probe, row_dir};

pub(crate) const MENU_FAVORITE: &str = "mobile.sheet.explorer_doc.favorite";
pub(crate) const MENU_DUPLICATE: &str = "mobile.sheet.explorer_doc.duplicate";
pub(crate) const MENU_TRASH: &str = "mobile.sheet.explorer_doc.trash";

impl MobileAppState {
    pub(crate) fn open_explorer_doc_actions(&mut self, doc: &str, trigger: &str, now: f64) -> bool {
        let ws_id = self.active_workspace_id().to_owned();
        if !self.can_open_explorer_doc_actions(&ws_id, doc) {
            return false;
        }
        self.home.explorer_action_doc = Some(doc.to_string());
        self.open_sheet_from(MobileSheet::ExplorerDocActions, Some(trigger), now);
        true
    }
}

pub(crate) fn menu_actions(state: &MobileAppState) -> Vec<MenuItem> {
    let locale = state.locale();
    let ws_id = state.active_workspace_id();
    let Some(doc_id) = state.home.explorer_action_doc.as_deref() else {
        return Vec::new();
    };
    let doc = state.doc_by_id(doc_id);
    let starred = doc.is_some_and(|doc| doc.is_favorite);
    let not_trashed = doc.is_some_and(|doc| !doc.trashed);
    let mut items = Vec::with_capacity(3);
    if state.can_favorite_doc(ws_id, doc_id) {
        items.push((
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
        ));
    }
    if state.can_duplicate_doc(ws_id, doc_id) {
        items.push((
            MENU_DUPLICATE,
            Key::MobileShellDuplicateDoc.t(locale),
            icons::DUPLICATE,
        ));
    }
    if state.can_write_doc(ws_id, doc_id) && not_trashed {
        items.push((
            MENU_TRASH,
            Key::MobileShellMoveToTrash.t(locale),
            icons::DELETE,
        ));
    }
    items
}

/// Menu item: accessibility ID, label, and icon.
pub(crate) type MenuItem = (&'static str, &'static str, ui_tokens::IconDef);

/// The rows of a menu sheet: `MENU_TRASH` is a danger row after a group separator, and each
/// tap calls `perform` with the item ID.
pub(in crate::views) fn render_menu(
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
        if id == MENU_TRASH && idx > 0 {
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

/// Title of a duplicated document, matching JS `0.27.5` `getDuplicatedDocTitle`:
/// a trailing `(n)` becomes `(n+1)`, and any other title gets `(1)`.
pub(crate) fn duplicated_doc_title(title: &str) -> String {
    let numbered = title
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once('('))
        .filter(|(_, digits)| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
    match numbered {
        Some((base, digits)) => {
            let next = digits
                .parse::<u64>()
                .map_or(u64::MAX, |n| n.saturating_add(1));
            format!("{base}({next})")
        }
        None => format!("{title}(1)"),
    }
}

impl MobileShellView {
    pub(in crate::views) fn perform_explorer_menu_action(&mut self, id: &str, now: f64) -> bool {
        use blocksuite_playground_doc::{
            refs::extract_outbound_doc_refs, session::PageDocSession, try_random_client_id,
        };

        let Some(doc_id) = self.state.home.explorer_action_doc.clone() else {
            return false;
        };
        let ws_id = self.state.active_workspace_id().to_string();
        if self.state.active_sheet != MobileSheet::ExplorerDocActions {
            return false;
        }
        match id {
            MENU_FAVORITE => {
                if !self.state.can_favorite_doc(&ws_id, &doc_id) {
                    return false;
                }
                let changed = self.toggle_favorite_action(&ws_id, &doc_id, now);
                self.state.close_sheet(now);
                changed
            }
            MENU_TRASH => {
                if !self.state.can_write_doc(&ws_id, &doc_id) {
                    return false;
                }
                let trigger = self.state.sheet_trigger_a11y_id.clone();
                self.state
                    .request_trash_doc_scoped(&ws_id, &doc_id, trigger.as_deref(), now)
            }
            MENU_DUPLICATE => {
                if !self.state.can_duplicate_doc(&ws_id, &doc_id) {
                    return false;
                }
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
                let result: Result<bool, String> = (|| {
                    let ws = self.state.active_workspace();
                    let Some(mut doc) = ws.doc(&doc_id).cloned() else {
                        return Ok(false);
                    };
                    let seed = try_random_client_id().map_err(|err| err.to_string())?;
                    let id = format!("doc-{seed:x}");
                    if ws.doc(&id).is_some() || doc.trashed {
                        return Ok(false);
                    }
                    let bytes = if let Some(bytes) = ws.doc_crdt_updates().get(&doc_id) {
                        bytes.clone()
                    } else if let Some(bridge) = &self.workspace_bridge {
                        let mut bridge = bridge.lock().unwrap_or_else(|err| err.into_inner());
                        if bridge.session().space_id() != ws_id {
                            return Ok(false);
                        }
                        bridge
                            .session_mut()
                            .open_document(&doc_id)
                            .map_err(|err| err.to_string())?
                            .encode_update_v1()
                            .map_err(|err| err.to_string())?
                    } else {
                        let Some(bytes) = super::page_content::first_page_update(&ws_id, &doc)
                        else {
                            return Err("failed to build source document update".into());
                        };
                        bytes
                    };
                    let mut copy = PageDocSession::new(
                        &id,
                        try_random_client_id().map_err(|err| err.to_string())?,
                    )
                    .map_err(|err| err.to_string())?;
                    copy.apply_remote_update_v1(&bytes)
                        .map_err(|err| err.to_string())?;
                    let snapshot = copy.read_page_snapshot().map_err(|err| err.to_string())?;
                    let Some(root) = snapshot.root.as_ref() else {
                        return Err("missing root block in source document".into());
                    };
                    let edges = extract_outbound_doc_refs(&snapshot);
                    let title = duplicated_doc_title(&doc.title);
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
                        .map_err(|err| err.to_string())?;
                    if let Some(bridge) = &self.workspace_bridge {
                        let mut bridge = bridge.lock().unwrap_or_else(|err| err.into_inner());
                        return bridge
                            .duplicate_document(&mut self.state, &doc_id, &title, &copy, updated_ms)
                            .map_err(|err| err.to_string());
                    }
                    let update = copy.encode_update_v1().map_err(|err| err.to_string())?;
                    doc.id.clone_from(&id);
                    doc.title = title;
                    doc.updated_date_ms = Some(updated_ms);
                    doc.updated_at_ms = updated_ms;
                    doc.outgoing_edges = edges;
                    doc.is_favorite = false;
                    doc.journal_date = None;
                    doc.clock = 1;
                    let ws = self.state.active_workspace_mut();
                    ws.link_graph
                        .replace_edges(&id, doc.outgoing_edges.clone(), doc.clock);
                    ws.docs_mut().insert(0, doc);
                    ws.doc_created_ms.insert(id.clone(), updated_ms);
                    ws.set_doc_crdt_update(&id, update);
                    ws.summary.doc_count = ws.active_doc_count();
                    Ok(true)
                })();
                match result {
                    Ok(true) => {
                        self.state.close_sheet(now);
                        true
                    }
                    Ok(false) => false,
                    Err(message) => {
                        self.state.show_line_toast(message, now);
                        false
                    }
                }
            }
            _ => false,
        }
    }
}

impl MobileShellView {
    pub(in crate::views) fn update_explorer_swipe(&mut self, window: &mut ui::Window, now: f64) {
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
                    && view.state.can_open_explorer_doc_actions(workspace, doc)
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
pub(in crate::views) fn docs_more_button(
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
    use super::duplicated_doc_title;

    #[test]
    fn duplicated_doc_title_matches_0_27_5_sequence_rules() {
        for (input, expected) in [
            ("", "(1)"),
            ("Foo", "Foo(1)"),
            ("Foo(1)", "Foo(2)"),
            ("Foo(9)", "Foo(10)"),
            ("Foo (bar)", "Foo (bar)(1)"),
            ("Foo()", "Foo()(1)"),
            ("Untitled", "Untitled(1)"),
        ] {
            assert_eq!(duplicated_doc_title(input), expected, "{input:?}");
        }
    }
}
