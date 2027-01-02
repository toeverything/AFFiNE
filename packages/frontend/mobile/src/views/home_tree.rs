//! Home content viewport and inline navigation tree.

use affine_client::DirectKind;
use ui::prelude::FluentBuilder;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    MobileRoute,
    contributions::{DocScope, HeaderAction},
    home_model::{
        DENSE_AT, HEADER_H, HomeAdd, HomeGeometry, HomeRow, HomeRowAction, HomeSection, TOP_H,
        TREE_BOTTOM_PAD, activate_home_row, clamp_scroll, home_model, recent_max_scroll,
    },
    state::MobileAppState,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    home_header::{floating_header, scrolling_header},
    recent_cards::recent_cards,
    row_dir,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_home(
    state: &mut MobileAppState,
    header_actions: &[HeaderAction],
    scope: Option<&DocScope>,
    width: f32,
    available_height: f32,
    palette: MobilePalette,
    dir: Direction,
    bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let model = home_model(state);
    let geometry = HomeGeometry::new(
        (available_height - HEADER_H).max(0.0),
        state.home_scroll_y,
        &model,
    );
    state.home_scroll_y = geometry.scroll_y;
    state.home.recent_scroll_x = clamp_scroll(
        state.home.recent_scroll_x,
        recent_max_scroll(model.recent.len(), width),
    );
    let dense = geometry.scroll_y >= DENSE_AT;
    let window = geometry.tree_window(&model);
    state
        .active_workspace()
        .derived
        .record_home_mounted_rows(window.visible_range.len());
    let mut content = div()
        .relative()
        .top(px(-geometry.scroll_y))
        .w_full()
        .flex()
        .flex_col()
        .flex_shrink(0.0);
    if geometry.visible(0.0, TOP_H) {
        content = content.child(scrolling_header(
            state, dense, geometry, palette, dir, bounds, cx,
        ));
    } else {
        content = content.child(spacer(TOP_H));
    }
    if geometry.tree_top > TOP_H {
        if geometry.visible(TOP_H, geometry.tree_top - TOP_H) {
            content = content.child(recent_cards(
                state, &model, width, geometry, palette, dir, bounds, cx,
            ));
        } else {
            content = content.child(spacer(geometry.tree_top - TOP_H));
        }
    }
    content = content.child(spacer(window.leading_spacer));
    for idx in window.visible_range {
        let visible = geometry.contains(geometry.row_top(&model, idx), model.rows[idx].height());
        if visible && let HomeRowAction::OpenDoc(doc_id, _, _, Some(true)) = &model.rows[idx].action
        {
            state.active_workspace().want_preview(doc_id);
        }
        content = content.child(render_row(
            &model.rows[idx],
            width,
            visible,
            palette,
            dir,
            bounds,
            cx,
        ));
    }
    content = content.child(spacer(window.trailing_spacer + TREE_BOTTOM_PAD));

    div()
        .id("mobile.home")
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .child(floating_header(
            state,
            header_actions,
            scope,
            dense,
            palette,
            dir,
            bounds,
            cx,
        ))
        .child(
            div()
                .id("mobile.home.scroll")
                .snapshot(
                    ui::snap_id!("mobile.home.scroll"),
                    Some(ui::snap_id!("mobile.shell.root")),
                )
                .relative()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .overflow_hidden()
                .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
                    let delta = event.delta.pixel_delta(px(32.0));
                    let dx: f32 = delta.x.into();
                    let dy: f32 = delta.y.into();
                    if dy.abs() > dx.abs() && !event.modifiers.shift {
                        this.state.home_scroll_y =
                            clamp_scroll(this.state.home_scroll_y - dy, geometry.max_scroll);
                        cx.notify();
                    }
                }))
                .child(content),
        )
}

fn spacer(height: f32) -> ui::Div {
    div().h(px(height)).flex_shrink(0.0)
}

/// Inline padding of the navigation list (`0.27.5` mobile navigation `list`, `padding: 0 8px`).
const LIST_PAD: f32 = 8.0;
/// Width of a nesting level (`rowIndent`, `20px` per level below the first).
const LEVEL_INDENT: f32 = 20.0;

#[allow(clippy::too_many_arguments)]
pub(super) fn section_header(
    section: HomeSection,
    title: &str,
    expanded: bool,
    visible: bool,
    palette: MobilePalette,
    dir: Direction,
    bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let id = section.id();
    let toggle_id = format!("{id}.toggle");
    let is_tree = section != HomeSection::Recent;
    // `CollapsibleSectionTrigger`: the `headlineRegular` title and, `2px` after it, the
    // `16px` `ToggleRightIcon` in `icon/tertiary`, turned `90deg` while the section is open.
    // A closed section points its toggle to the inline end, also in a right-to-left layout.
    row_dir(dir)
        .id(id)
        .when(visible, |el| {
            el.snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.home.scroll")),
            )
        })
        .relative()
        .w_full()
        .h(px(section.height(expanded)))
        .flex_shrink(0.0)
        .ps(px(LIST_PAD + 16.0), dir)
        .pe(px(LIST_PAD + 16.0), dir)
        .pt(px(section.top_padding()))
        .when(is_tree && expanded, |el| el.pb(px(8.0)))
        .gap(px(2.0))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.toggle_home_section_action(section);
            cx.notify();
        }))
        .child(a11y_bounds_probe(id, bounds.clone()))
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(17.0))
                .line_height(px(22.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(title.to_owned()),
        )
        .child(
            div()
                .id(toggle_id.clone())
                .when(visible, |el| {
                    el.snapshot(
                        ui::snap_id!("{toggle_id}"),
                        Some(ui::snap_id!("mobile.home.scroll")),
                    )
                })
                .size(px(16.0))
                .flex_shrink(0.0)
                .mt(px(1.0))
                .child(
                    svg()
                        .data(if expanded {
                            icons::TOGGLE_DOWN.svg.as_bytes()
                        } else {
                            icons::TOGGLE_RIGHT.svg.as_bytes()
                        })
                        .size(px(16.0))
                        .mirror_in_rtl(!expanded)
                        .text_color(palette.icon_tertiary),
                ),
        )
}

fn render_row(
    row: &std::sync::Arc<HomeRow>,
    width: f32,
    visible: bool,
    palette: MobilePalette,
    dir: Direction,
    bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    if let HomeRowAction::Section(section, expanded) = row.action {
        return section_header(
            section, &row.title, expanded, visible, palette, dir, bounds, cx,
        )
        .into_any_element();
    }
    let id = &row.id;
    let can_activate = !matches!(row.action, HomeRowAction::None);
    let indent = (row.depth as f32 * LEVEL_INDENT).min((width - 120.0).max(0.0));
    let icon = match &row.action {
        HomeRowAction::Folder(..)
        | HomeRowAction::Navigate(affine_client::NavTarget::Folder(_)) => {
            Some(tree_icon(icons::FOLDER, palette.icon_primary))
        }
        HomeRowAction::OpenDoc(_, _, doc_icon, _) => {
            Some(tree_icon(doc_icon.icon_def(), palette.icon_primary))
        }
        HomeRowAction::Add(_) => Some(tree_icon(icons::PLUS, palette.text_tertiary)),
        HomeRowAction::Tag(_, color) => Some(tag_dot_icon(palette.tag_dot_color(color.as_deref()))),
        HomeRowAction::Navigate(_) => Some(tree_icon(icons::VIEW_LAYERS, palette.icon_primary)),
        _ => None,
    };
    // The collapse arrow of `NavigationPanelTreeNode` at the end of the row: a `16px`
    // `ArrowDownSmallIcon`, turned `-90deg` while the node is collapsed. A collapsed arrow
    // points to the inline end, as the mirrored right-to-left layout of this shell needs.
    let arrow = row.disclosure().map(|expanded| {
        let row = std::sync::Arc::clone(row);
        let arrow_id = row.disclosure_id();
        let hit_id = format!("{arrow_id}.hit");
        div()
            .id(hit_id.clone())
            .when(visible, |el| {
                el.snapshot(
                    ui::snap_id!("{hit_id}"),
                    Some(ui::snap_id!("mobile.home.scroll")),
                )
            })
            .size(px(24.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .ms(px(-4.0), dir)
            .me(px(-4.0), dir)
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let now = this.now_ms(cx);
                if this.perform_home_row(&row, true, now) {
                    cx.notify();
                }
            }))
            .child(
                div()
                    .id(arrow_id.clone())
                    .when(visible, |el| {
                        el.snapshot(
                            ui::snap_id!("{arrow_id}"),
                            Some(ui::snap_id!("mobile.home.scroll")),
                        )
                    })
                    .size(px(16.0))
                    .flex_shrink(0.0)
                    .child(
                        svg()
                            .data(if expanded {
                                icons::ARROW_DOWN_SMALL.svg.as_bytes()
                            } else {
                                icons::ARROW_RIGHT_SMALL.svg.as_bytes()
                            })
                            .size(px(16.0))
                            .mirror_in_rtl(!expanded)
                            .text_color(palette.icon_primary),
                    )
                    .child(a11y_bounds_probe(arrow_id, bounds.clone())),
            )
    });
    let divider_id = format!("{id}.divider");
    // `itemRoot`: `8px` padding, `12px` gaps, and a `0.5px` `borderColor` line along its
    // bottom edge from the start of the indented node to the end of the list.
    let item = row_dir(dir)
        .relative()
        .size_full()
        .px(px(8.0))
        .gap(px(12.0))
        .children(icon)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .align_start_for(dir)
                .text_size(px(17.0))
                .line_height(px(22.0))
                .text_color(match row.action {
                    HomeRowAction::Add(_) => palette.text_tertiary,
                    HomeRowAction::None => palette.text_secondary,
                    _ => palette.text_primary,
                })
                .child(row.title.clone()),
        )
        .children(arrow)
        .child(
            div()
                .id(divider_id.clone())
                .when(visible, |el| {
                    el.snapshot(
                        ui::snap_id!("{divider_id}"),
                        Some(ui::snap_id!("mobile.home.scroll")),
                    )
                })
                .absolute()
                .bottom(px(0.0))
                .inset_s(px(0.0), dir)
                .inset_e(px(0.0), dir)
                .h(px(ui_kit::HAIRLINE_LOGICAL_PX))
                .child(ui_kit::hairline_h(palette.border).align_end()),
        );
    let mut el = div()
        .id(id.clone())
        .when(visible, |el| {
            el.snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.home.scroll")),
            )
        })
        .relative()
        .w_full()
        .h(px(row.height()))
        .flex_shrink(0.0)
        .ps(px(LIST_PAD + indent), dir)
        .pe(px(LIST_PAD), dir);
    if can_activate {
        let row = std::sync::Arc::clone(row);
        el = el
            .on_click(cx.listener(move |this, _, _, cx| {
                let now = this.now_ms(cx);
                if this.perform_home_row(&row, false, now) {
                    cx.notify();
                }
            }))
            .child(a11y_bounds_probe(id.clone(), bounds.clone()));
    }
    el.child(item).into_any_element()
}

/// A `24px` icon in the `32px` `iconContainer` of a node.
fn tree_icon(icon: icons::IconDef, color: ui::Hsla) -> ui::AnyElement {
    icon_container(
        svg()
            .data(icon.svg.as_bytes())
            .size(px(24.0))
            .text_color(color)
            .into_any_element(),
    )
}

/// The `14px` round color dot of a tag (`tagIcon`) in the `32px` `iconContainer`.
fn tag_dot_icon(color: ui::Hsla) -> ui::AnyElement {
    icon_container(
        div()
            .size(px(14.0))
            .rounded(px(7.0))
            .bg(color)
            .into_any_element(),
    )
}

fn icon_container(child: ui::AnyElement) -> ui::AnyElement {
    div()
        .size(px(32.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .child(child)
        .into_any_element()
}

impl MobileShellView {
    pub(super) fn perform_home_row(&mut self, row: &HomeRow, disclosure: bool, now: f64) -> bool {
        if self.state.route != MobileRoute::Home {
            return false;
        }
        if disclosure {
            #[cfg(not(target_family = "wasm"))]
            if let HomeRowAction::OpenDoc(id, _, _, Some(false)) = &row.action
                && self.connection.is_some()
            {
                self.request_connected_page(id);
            }
            let changed = self.state.toggle_home_disclosure(row);
            if changed {
                self.state.persist_home_expansion();
            }
            return changed;
        }
        if let HomeRowAction::Add(action) = &row.action {
            return self.create_home_row_doc(action, now);
        }
        let changed = activate_home_row(&mut self.state, row);
        if changed
            && matches!(
                row.action,
                HomeRowAction::Section(..) | HomeRowAction::Folder(..)
            )
        {
            self.state.persist_home_expansion();
        }
        changed
    }

    pub(super) fn toggle_home_section_action(&mut self, section: HomeSection) {
        self.state.toggle_home_section(section);
        self.state.persist_home_expansion();
    }

    fn create_home_row_doc(&mut self, action: &HomeAdd, now: f64) -> bool {
        if !action.permitted(&self.state) {
            return false;
        }
        let time = self.doc_edit_time_ms(now);
        #[cfg(not(target_family = "wasm"))]
        if let HomeAdd::LinkedDoc(id) = action
            && self.connection.is_some()
            && !self.is_connected_page_ready(id)
        {
            // The new page needs a place in its parent, so it waits for the parent.
            let action = action.clone();
            self.after_connected_page(id, move |shell, now| {
                shell.create_home_row_doc(&action, now);
            });
            return false;
        }
        let changed = if let Some(shared) = &self.workspace_bridge {
            shared
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .create_home_doc(&mut self.state, action, time)
                .unwrap_or(false)
        } else {
            match action {
                HomeAdd::Favorite => {
                    let id =
                        self.state
                            .create_doc_with_placement(None, true, DirectKind::Home, now);
                    if id.is_empty() {
                        return false;
                    }
                    let workspace = self.state.active_workspace_id().to_owned();
                    self.state.toggle_favorite_scoped(&workspace, &id);
                    true
                }
                HomeAdd::Folder(folder) => !self
                    .state
                    .create_doc_with_placement(Some(folder), true, DirectKind::Home, now)
                    .is_empty(),
                HomeAdd::LinkedDoc(parent) => self.create_showcase_linked_doc(parent, time, now),
            }
        };
        if changed {
            self.play_haptic(4);
        }
        changed
    }

    fn create_showcase_linked_doc(&mut self, parent: &str, time: i64, _now: f64) -> bool {
        use blocksuite_playground_doc::{
            read::BlockContent, refs::extract_outbound_doc_refs, session::PageDocSession,
            try_random_client_id,
        };
        let parent_page = || {
            let ws = self.state.active_workspace();
            let record = ws.doc(parent)?;
            let source = super::page_content::page_session(
                try_random_client_id().ok()?,
                &ws.scope.workspace_id,
                record,
                ws.doc_crdt_updates().get(parent).map(Vec::as_slice),
            )?;
            let base = source.page(parent)?.encode_update_v1().ok()?;
            let mut page = PageDocSession::new(parent, try_random_client_id().ok()?).ok()?;
            page.apply_remote_update_v1(&base).ok()?;
            let root = page.read_page_snapshot().ok()?.root?;
            let note = root
                .walk()
                .find(|node| matches!(node.content, BlockContent::Note { .. }))?
                .id
                .clone();
            Some((page, note))
        };
        let Some((mut page, note)) = parent_page() else {
            return false;
        };
        let Ok(block) = crate::state_ops::random_entity_id("p") else {
            return false;
        };
        let Ok(child) = crate::state_ops::random_entity_id("doc") else {
            return false;
        };
        if self.state.active_workspace().doc(&child).is_some() {
            return false;
        }
        let linked = (|| {
            affine_client::links::append_linked_doc(
                &mut page,
                &note,
                &child,
                &block,
                time.max(0) as u64,
            )
            .ok()??;
            let edges = extract_outbound_doc_refs(&page.read_page_snapshot().ok()?);
            let bytes = page.encode_update_v1().ok()?;
            Some((edges, bytes))
        })();
        let Some((edges, bytes)) = linked else {
            return false;
        };
        let ws = self.state.active_workspace_mut();
        if ws.doc(parent).is_none() {
            return false;
        }
        ws.docs_mut().insert(
            0,
            crate::state::MobileDocRecord {
                id: child.clone(),
                title: String::new(),
                body_preview: String::new(),
                tags: Vec::new(),
                updated_date_ms: Some(time),
                updated_at_ms: time,
                is_favorite: false,
                trashed: false,
                journal_date: None,
                primary_mode: crate::state::DocMode::Page,
                clock: 1,
                outgoing_edges: Vec::new(),
                blocks: Vec::new(),
            },
        );
        ws.doc_created_ms.insert(child.clone(), time);
        ws.link_graph.replace_edges(&child, Vec::new(), 1);
        ws.summary.doc_count = ws.active_doc_count();
        ws.set_doc_crdt_update(parent, bytes);
        if let Some(doc) = ws.doc_mut(parent) {
            doc.outgoing_edges.clone_from(&edges);
            doc.clock += 1;
            let clock = doc.clock;
            ws.link_graph.replace_edges(parent, edges, clock);
        }
        self.state
            .open_doc(&child, affine_client::Origin::Direct(DirectKind::Home));
        true
    }
}
