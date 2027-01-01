//! Bottom-of-page starter bar and bi-directional links footer rendered via
//! `PlaygroundView::set_page_footer_slot`.

mod backlink_preview;
mod starter_bar;

use std::{
    collections::{BTreeMap, BTreeSet},
    hash::Hasher,
    rc::Rc,
};

use affine_i18n::Key;
use ui::{
    Context, FocusHandle, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div, px, svg,
};
use ui_i18n::Locale;

use super::{DesktopShellView, page_header::KeyedPageSlot};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{DatabaseBacklink, DatabaseBacklinks},
    workbench::page_header::doc_icon::DocFallbackIcon,
};
pub(crate) use backlink_preview::expand_rich_text_plain;
use backlink_preview::{
    BacklinkExcerpt, EXCERPT_ROW_HEIGHT, collect_backlink_excerpts, render_backlink_doc_section,
};
use starter_bar::{
    STARTER_BAR_HEIGHT, StarterBarContribBadge, StarterBarSnapshot, render_starter_bar,
    should_show_starter_bar, snapshot_starter_bar,
};

const COLLAPSED_HEIGHT: f32 = 46.0;
const SECTION_HEADER_HEIGHT: f32 = 24.0;
pub(super) const LINK_ROW_HEIGHT: f32 = 28.0;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FooterLinkItem {
    id: String,
    title: String,
    kind: DocFallbackIcon,
    excerpts: Vec<BacklinkExcerpt>,
}

#[derive(Clone, PartialEq, Eq)]
struct FooterLinksKey {
    workspace_idx: usize,
    meta_rev: u64,
    link_index_rev: u64,
    display_language: String,
    today_date: String,
    backlink_revs: Vec<(String, u64)>,
}

struct CachedFooterEntry {
    key: FooterLinksKey,
    db_rows: Rc<[DatabaseBacklink]>,
    backlinks: Rc<[FooterLinkItem]>,
    outgoing: Rc<[FooterLinkItem]>,
}

#[derive(Default)]
struct DocFooterCache {
    db_cache: DatabaseBacklinks,
    cached: Option<CachedFooterEntry>,
    builds: u64,
}

/// Per-document backlink and outgoing-link cache retained across steady-state frames.
#[derive(Default)]
pub(crate) struct PageFooterCache {
    workspace_id: String,
    last_prune_rev: Option<(usize, u64)>,
    docs: BTreeMap<String, DocFooterCache>,
    pub(super) expanded_backlink_docs: BTreeSet<(String, String, String)>,
    pub(super) starter_template_menu_open: BTreeSet<(usize, String, String)>,
}

impl PageFooterCache {
    #[cfg(test)]
    pub(crate) fn builds_for(&self, ws_id: &str, doc_id: &str) -> u64 {
        if self.workspace_id != ws_id {
            return 0;
        }
        self.docs.get(doc_id).map_or(0, |doc| doc.builds)
    }

    #[cfg(test)]
    pub(crate) fn cached_doc_count(&self, ws_id: &str) -> usize {
        if self.workspace_id != ws_id {
            return 0;
        }
        self.docs.len()
    }
}

impl DesktopShellView {
    pub(crate) fn set_modal_focus(
        &mut self,
        modal: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_shell_focus(modal, window, cx);
    }

    pub(crate) fn prepare_page_footer_slot(
        &self,
        pane_idx: usize,
        doc_id: &str,
        palette: DesktopPalette,
        cx: &Context<Self>,
    ) -> (Option<KeyedPageSlot>, bool) {
        slot(pane_idx, doc_id, self, palette, cx)
    }
}

fn is_footer_expanded(expanded: &BTreeSet<(String, String)>, ws_id: &str, doc_id: &str) -> bool {
    !expanded.is_empty()
        && expanded
            .iter()
            .any(|(ws, doc)| ws == ws_id && doc == doc_id)
}

fn prune_cache(shell: &DesktopShellView, ws_id: &str) {
    let store = &shell.state.store;
    let rev = (store.active_workspace_idx, store.derived.meta_rev);
    let mut cache = shell.page_footer_cache.borrow_mut();
    if cache.workspace_id != ws_id {
        cache.docs.clear();
        cache.expanded_backlink_docs.clear();
        cache.starter_template_menu_open.clear();
        cache.workspace_id = ws_id.to_owned();
        cache.last_prune_rev = Some(rev);
        return;
    }
    if cache.last_prune_rev != Some(rev) {
        if !cache.docs.is_empty() {
            cache.docs.retain(|id, _| store.get_doc(id).is_some());
        }
        cache.last_prune_rev = Some(rev);
    }
}

#[allow(clippy::too_many_arguments)]
fn footer_content_key(
    pane_idx: usize,
    ws_id: &str,
    doc_id: &str,
    show_links: bool,
    expanded: bool,
    show_starter: bool,
    starter_visit: Option<(crate::split_view::PaneId, (u64, u64))>,
    starter_contrib_badges: &[StarterBarContribBadge],
    template_menu_key: Option<(u64, &str)>,
    expanded_backlink_ids: &[String],
    display_language: &str,
    links: Option<&(Rc<[FooterLinkItem]>, Rc<[FooterLinkItem]>)>,
    dark: bool,
) -> u64 {
    let (backlink_items, outgoing_items) =
        links.map_or((&[][..], &[][..]), |(bl, out)| (&**bl, &**out));
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(
        &(
            pane_idx,
            ws_id,
            doc_id,
            show_links,
            expanded,
            show_starter,
            starter_visit,
            starter_contrib_badges,
        ),
        &mut hasher,
    );
    std::hash::Hash::hash(
        &(
            template_menu_key,
            expanded_backlink_ids,
            display_language,
            backlink_items,
            outgoing_items,
            dark,
        ),
        &mut hasher,
    );
    hasher.finish()
}

pub(crate) fn slot(
    pane_idx: usize,
    doc_id: &str,
    shell: &DesktopShellView,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> (Option<KeyedPageSlot>, bool) {
    if shell.state.store.get_doc(doc_id).is_none() {
        return (None, true);
    }
    let show_links = shell.state.editor_settings.display_bi_directional_link;
    let show_starter = should_show_starter_bar(shell, pane_idx, doc_id);
    if !show_starter && !show_links {
        return (None, true);
    }
    let ws_id = shell.state.store.active_workspace().id.as_str();
    prune_cache(shell, ws_id);
    let template_menu_open = show_starter
        && shell
            .page_footer_cache
            .borrow()
            .starter_template_menu_open
            .iter()
            .any(|(p, ws, doc)| *p == pane_idx && ws == ws_id && doc == doc_id);
    let expanded = show_links && is_footer_expanded(&shell.page_footer_expanded, ws_id, doc_id);
    let (links, settled) = if expanded {
        let Some(entry) = shell.state.store.get_doc(doc_id) else {
            return (None, true);
        };
        let (backlinks, outgoing, settled) =
            resolve_links(shell, ws_id, doc_id, &entry.meta.outgoing_refs);
        (Some((backlinks, outgoing)), settled)
    } else {
        (None, true)
    };
    let expanded_backlink_ids: Vec<String> = if expanded {
        shell
            .page_footer_cache
            .borrow()
            .expanded_backlink_docs
            .iter()
            .filter(|(ws, doc, _)| ws == ws_id && doc == doc_id)
            .map(|(_, _, link_doc)| link_doc.clone())
            .collect()
    } else {
        Vec::new()
    };

    let locale = shell.state.locale();
    let starter = show_starter
        .then(|| snapshot_starter_bar(shell, pane_idx, doc_id, locale, template_menu_open, cx));
    let starter_visit = starter.as_ref().map(StarterBarSnapshot::visit_key);
    let starter_contrib_badges = starter
        .as_ref()
        .map_or(&[][..], |snap| snap.contrib_badges());
    let template_menu_key = template_menu_open.then_some((
        shell.state.store.derived.meta_rev,
        shell.state.today_date.as_str(),
    ));
    let content_key = footer_content_key(
        pane_idx,
        ws_id,
        doc_id,
        show_links,
        expanded,
        show_starter,
        starter_visit,
        starter_contrib_badges,
        template_menu_key,
        &expanded_backlink_ids,
        shell.state.display_language.as_str(),
        links.as_ref(),
        shell.state.theme == ui_tokens::ThemeMode::Dark,
    );

    const FOOTER_VERTICAL_PADDING: f32 = 20.0;
    let links_height = if !show_links {
        0.0
    } else {
        match &links {
            None => COLLAPSED_HEIGHT,
            Some((backlinks, outgoing)) => {
                let bl_rows = backlinks.len();
                let out_rows = outgoing.len();
                let excerpt_rows: usize = backlinks
                    .iter()
                    .filter(|item| expanded_backlink_ids.contains(&item.id))
                    .map(|item| item.excerpts.len())
                    .sum();
                COLLAPSED_HEIGHT
                    + 16.0
                    + (SECTION_HEADER_HEIGHT * 2.0)
                    + ((bl_rows + out_rows) as f32 * LINK_ROW_HEIGHT)
                    + (excerpt_rows as f32 * EXCERPT_ROW_HEIGHT)
                    + 12.0
            }
        }
    };
    let expected_height = match (show_starter, show_links) {
        (true, false) => STARTER_BAR_HEIGHT + FOOTER_VERTICAL_PADDING,
        (true, true) => STARTER_BAR_HEIGHT + 8.0 + links_height,
        (false, true) => links_height,
        (false, false) => 0.0,
    };

    let ws_id = ws_id.to_owned();
    let doc_id = doc_id.to_owned();
    let shell = cx.weak_entity();
    let slot = KeyedPageSlot::new(expected_height, content_key, move |window, _| {
        render_footer(
            pane_idx,
            &ws_id,
            &doc_id,
            locale,
            window.layout_direction(),
            starter.as_ref(),
            template_menu_open,
            show_links,
            expanded,
            &expanded_backlink_ids,
            links.as_ref().map(|(bl, out)| (&**bl, &**out)),
            palette,
            &shell,
        )
    });
    (Some(slot), settled)
}

fn resolve_links(
    shell: &DesktopShellView,
    ws_id: &str,
    doc_id: &str,
    outgoing_refs: &[String],
) -> (Rc<[FooterLinkItem]>, Rc<[FooterLinkItem]>, bool) {
    let store = &shell.state.store;
    let backlink_revs: Vec<(String, u64)> = store
        .backlinks_for(doc_id)
        .into_iter()
        .map(|meta| {
            let rev = store.get_doc(&meta.id).map_or(0, |entry| entry.revision);
            (meta.id.clone(), rev)
        })
        .collect();
    let key = FooterLinksKey {
        workspace_idx: store.active_workspace_idx,
        meta_rev: store.derived.meta_rev,
        link_index_rev: store.derived_work().link_index_updates,
        display_language: shell.state.display_language.clone(),
        today_date: shell.state.today_date.clone(),
        backlink_revs,
    };
    let mut cache = shell.page_footer_cache.borrow_mut();
    if cache.workspace_id != ws_id {
        cache.docs.clear();
        cache.workspace_id = ws_id.to_owned();
        cache.last_prune_rev = Some((key.workspace_idx, key.meta_rev));
    }
    let doc_cache = cache.docs.entry(doc_id.to_owned()).or_default();
    let (db_rows, settled) = store.database_backlink_rows(doc_id, &mut doc_cache.db_cache);
    if let Some(cached) = doc_cache
        .cached
        .as_ref()
        .filter(|cached| cached.key == key && Rc::ptr_eq(&cached.db_rows, &db_rows))
    {
        return (
            Rc::clone(&cached.backlinks),
            Rc::clone(&cached.outgoing),
            settled,
        );
    }

    let backlinks: Rc<[FooterLinkItem]> = collect_backlink_items(shell, doc_id, &db_rows).into();
    let outgoing: Rc<[FooterLinkItem]> = collect_outgoing_items(shell, outgoing_refs).into();
    doc_cache.builds += 1;
    doc_cache.cached = Some(CachedFooterEntry {
        key,
        db_rows,
        backlinks: Rc::clone(&backlinks),
        outgoing: Rc::clone(&outgoing),
    });
    (backlinks, outgoing, settled)
}

fn collect_backlink_items(
    shell: &DesktopShellView,
    doc_id: &str,
    db_rows: &[DatabaseBacklink],
) -> Vec<FooterLinkItem> {
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    let store = &shell.state.store;
    let locale = shell.state.locale();
    let target_title = store
        .get_doc(doc_id)
        .map(|entry| entry.meta.title.as_str())
        .filter(|title| !title.trim().is_empty())
        .unwrap_or(Key::DocPageHeaderUntitled.t(locale));
    for meta in store.backlinks_for(doc_id) {
        if seen.insert(meta.id.clone()) {
            let excerpts = collect_backlink_excerpts(store, &meta.id, doc_id, target_title, locale);
            rows.push(FooterLinkItem {
                id: meta.id.clone(),
                title: meta.title.clone(),
                kind: DocFallbackIcon::from_doc(meta, &shell.state.today_date),
                excerpts,
            });
        }
    }
    for db_row in db_rows {
        if seen.insert(db_row.doc_id.clone())
            && let Some(entry) = store.get_doc(&db_row.doc_id)
            && !entry.meta.trashed
        {
            rows.push(FooterLinkItem {
                id: entry.meta.id.clone(),
                title: entry.meta.title.clone(),
                kind: DocFallbackIcon::from_doc(&entry.meta, &shell.state.today_date),
                excerpts: vec![BacklinkExcerpt {
                    block_id: db_row.database_id.clone(),
                    preview: db_row.database_name.clone(),
                    is_edgeless: false,
                }],
            });
        }
    }
    rows
}

fn collect_outgoing_items(shell: &DesktopShellView, refs: &[String]) -> Vec<FooterLinkItem> {
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    let store = &shell.state.store;
    for id in refs {
        if seen.insert(id.clone())
            && let Some(entry) = store.get_doc(id)
            && !entry.meta.trashed
        {
            rows.push(FooterLinkItem {
                id: entry.meta.id.clone(),
                title: entry.meta.title.clone(),
                kind: DocFallbackIcon::from_doc(&entry.meta, &shell.state.today_date),
                excerpts: Vec::new(),
            });
        }
    }
    rows
}

fn footer_root_id(pane_idx: usize) -> ui::ElementId {
    ("desktop.page_footer", pane_idx).into()
}

fn footer_toggle_id(pane_idx: usize) -> ui::ElementId {
    ("desktop.page_footer.toggle", pane_idx).into()
}

pub(super) fn link_row_element_id(
    pane_idx: usize,
    group_key: &'static str,
    doc_id: &str,
) -> ui::ElementId {
    ui::ElementId::NamedInteger(
        SharedString::new_static("page-footer-link"),
        ui::hash(&(pane_idx, group_key, doc_id)),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_footer(
    pane_idx: usize,
    ws_id: &str,
    doc_id: &str,
    locale: Locale,
    direction: ui::Direction,
    starter: Option<&StarterBarSnapshot>,
    template_menu_open: bool,
    show_links: bool,
    expanded: bool,
    expanded_backlink_ids: &[String],
    links: Option<(&[FooterLinkItem], &[FooterLinkItem])>,
    palette: DesktopPalette,
    shell: &WeakEntity<DesktopShellView>,
) -> ui::AnyElement {
    let root_snapshot = if pane_idx == 0 {
        ui::snap_id!("desktop.page_footer")
    } else {
        ui::snap_id!("desktop.pane.{pane_idx}.page_footer")
    };
    let toggle_snapshot = if pane_idx == 0 {
        ui::snap_id!("desktop.page_footer.toggle")
    } else {
        ui::snap_id!("desktop.pane.{pane_idx}.page_footer.toggle")
    };
    let toggle_label = if expanded {
        Key::DocPageHeaderFooterHide.t(locale)
    } else {
        Key::DocPageHeaderFooterShow.t(locale)
    };
    let toggle_shell = shell.clone();
    let toggle_ws = ws_id.to_owned();
    let toggle_doc = doc_id.to_owned();

    let mut container = div()
        .id(footer_root_id(pane_idx))
        .snapshot(root_snapshot, Some(ui::snap_id!("desktop.workbench")))
        .w_full()
        .pt(px(12.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some(starter) = starter {
        container = container.child(render_starter_bar(
            pane_idx,
            ws_id,
            doc_id,
            template_menu_open,
            locale,
            palette,
            starter,
            shell,
        ));
    }

    if show_links {
        if !expanded {
            container = container.child(div().w_full().h(px(1.0)).bg(palette.border));
        }

        container = container.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_secondary)
                        .child(Key::DocPageHeaderBiDirectionalLinks.t(locale)),
                )
                .child(
                    div()
                        .id(footer_toggle_id(pane_idx))
                        .snapshot(toggle_snapshot, Some(ui::snap_id!("desktop.workbench")))
                        .snapshot_text(toggle_label)
                        .min_h(px(24.0))
                        .flex()
                        .items_center()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_secondary)
                        .hover(move |s| s.bg(palette.hover_overlay))
                        .cursor_pointer()
                        .on_click(move |_, _, app| {
                            let key = (toggle_ws.clone(), toggle_doc.clone());
                            let _ = toggle_shell.update(app, |view, cx| {
                                if !view.page_footer_expanded.remove(&key) {
                                    view.page_footer_expanded.insert(key);
                                }
                                cx.notify();
                            });
                        })
                        .child(toggle_label),
                ),
        );

        if let Some((backlinks, outgoing)) = links {
            container = container
                .child(div().w_full().h(px(1.0)).bg(palette.border))
                .child(render_backlinks_section(
                    pane_idx,
                    ws_id,
                    doc_id,
                    Key::DocPageHeaderBacklinks.t(locale),
                    Key::DocPageHeaderUntitled.t(locale),
                    backlinks,
                    expanded_backlink_ids,
                    direction,
                    palette,
                    shell,
                ))
                .child(render_outgoing_group(
                    pane_idx,
                    Key::DocPageHeaderOutgoingLinks.t(locale),
                    Key::DocPageHeaderUntitled.t(locale),
                    outgoing,
                    ws_id,
                    palette,
                    shell,
                ));
        }
    }

    container.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_backlinks_section(
    pane_idx: usize,
    ws_id: &str,
    doc_id: &str,
    title: &'static str,
    untitled_label: &'static str,
    links: &[FooterLinkItem],
    expanded_backlink_ids: &[String],
    direction: ui::Direction,
    palette: DesktopPalette,
    shell: &WeakEntity<DesktopShellView>,
) -> ui::Div {
    let total_refs: usize = links.iter().map(|item| item.excerpts.len().max(1)).sum();
    let header_text = format!("{title} · {total_refs}");
    let group_snapshot = if pane_idx == 0 {
        ui::snap_id!("desktop.page_footer.backlinks_group")
    } else {
        ui::snap_id!("desktop.pane.{pane_idx}.page_footer.backlinks_group")
    };
    let parent_snapshot = if pane_idx == 0 {
        ui::snap_id!("desktop.page_footer")
    } else {
        ui::snap_id!("desktop.pane.{pane_idx}.page_footer")
    };
    let mut section = div()
        .snapshot(group_snapshot, Some(parent_snapshot))
        .snapshot_text(header_text.clone())
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_muted)
                .py(px(2.0))
                .child(header_text),
        );
    if links.is_empty() {
        return section;
    }
    let Some(shell_entity) = shell.upgrade() else {
        return section;
    };
    for item in links {
        let is_open = expanded_backlink_ids.contains(&item.id);
        section = section.child(render_backlink_doc_section(
            pane_idx,
            ws_id,
            doc_id,
            item,
            untitled_label,
            is_open,
            direction,
            palette,
            &shell_entity,
        ));
    }
    section
}

#[allow(clippy::too_many_arguments)]
fn render_outgoing_group(
    pane_idx: usize,
    title: &'static str,
    untitled_label: &'static str,
    links: &[FooterLinkItem],
    ws_id: &str,
    palette: DesktopPalette,
    shell: &WeakEntity<DesktopShellView>,
) -> ui::Div {
    let header_text = format!("{title} · {}", links.len());
    let group_snapshot = if pane_idx == 0 {
        ui::snap_id!("desktop.page_footer.outgoing_group")
    } else {
        ui::snap_id!("desktop.pane.{pane_idx}.page_footer.outgoing_group")
    };
    let parent_snapshot = if pane_idx == 0 {
        ui::snap_id!("desktop.page_footer")
    } else {
        ui::snap_id!("desktop.pane.{pane_idx}.page_footer")
    };
    let mut section = div()
        .snapshot(group_snapshot, Some(parent_snapshot))
        .snapshot_text(header_text.clone())
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_muted)
                .py(px(2.0))
                .child(header_text),
        );
    if links.is_empty() {
        return section;
    }
    for item in links {
        let id = &item.id;
        let label: SharedString = if item.title.trim().is_empty() {
            SharedString::new_static(untitled_label)
        } else {
            item.title.clone().into()
        };
        let icon = item.kind.icon_svg();
        let click_shell = shell.clone();
        let target_ws = ws_id.to_owned();
        let target_id = id.clone();
        section = section.child(
            div()
                .id(link_row_element_id(pane_idx, "outgoing", id.as_str()))
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_h(px(LINK_ROW_HEIGHT))
                .px(px(6.0))
                .rounded(px(6.0))
                .text_size(px(13.0))
                .text_color(palette.text_primary)
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_overlay))
                .on_click(move |event, _, app| {
                    let modifiers = event.modifiers();
                    let _ = click_shell.update(app, |shell, cx| {
                        if shell.state.store.active_workspace().id != target_ws {
                            return;
                        }
                        if modifiers.shift {
                            shell.state.open_peek_view_with_mode(&target_id, None);
                        } else if modifiers.platform || modifiers.control {
                            shell.state.open_header_doc_in_new_tab(&target_id);
                        } else {
                            shell.state.open_doc_in_active_pane(&target_id);
                        }
                        cx.notify();
                    });
                })
                .child(
                    svg()
                        .data(icon)
                        .size(px(16.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_muted),
                )
                .child(div().min_w_0().truncate().child(label)),
        );
    }
    section
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use affine_store::directory::DocMode;
    use ui::{
        AppContext, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, px,
        size,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, palette_for, register_desktop_fonts, split_view::DocViewMode};

    fn with_test_shell(
        theme: ThemeMode,
        f: impl FnOnce(
            &mut DesktopShellView,
            &mut ui::Context<DesktopShellView>,
            &mut ui::HeadlessWindow,
        ),
    ) {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let state = DesktopAppState::seed_showcase(theme, "2026-12-08");
                        DesktopShellView::new(state, cx)
                    })
                },
            )
            .expect("desktop window")
        });
        let mut window = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        window.request_frame();
        let _ = app.update(|cx| handle.update(cx, |view, _, cx| f(view, cx, &mut window)));
    }

    #[test]
    fn language_switch_invalidates_footer_slot_content_key_across_states() {
        let en_collapsed = footer_content_key(
            0,
            "ws-1",
            "doc-sync",
            true,
            false,
            false,
            None,
            &[],
            None,
            &[],
            "en",
            None,
            false,
        );
        let zh_collapsed = footer_content_key(
            0,
            "ws-1",
            "doc-sync",
            true,
            false,
            false,
            None,
            &[],
            None,
            &[],
            "zh-Hans",
            None,
            false,
        );
        assert_ne!(
            en_collapsed, zh_collapsed,
            "collapsed footer content_key must change on display_language switch"
        );
        let zh_expanded = footer_content_key(
            0,
            "ws-1",
            "doc-sync",
            true,
            true,
            false,
            None,
            &[],
            None,
            &[],
            "zh-Hans",
            None,
            false,
        );
        let fr_expanded = footer_content_key(
            0,
            "ws-1",
            "doc-sync",
            true,
            true,
            false,
            None,
            &[],
            None,
            &[],
            "fr",
            None,
            false,
        );
        assert_ne!(
            zh_expanded, fr_expanded,
            "expanded footer content_key must change on display_language switch"
        );

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut state =
                            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
                        state.navigate_active_pane(crate::DesktopRoute::Doc("doc-sync".into()));
                        state.close_modal();
                        DesktopShellView::new(state, cx)
                    })
                },
            )
            .expect("desktop window")
        });
        platform.run_until_parked();
        let window = platform.windows().into_iter().next().expect("window");
        let label = |lang: &str, expand: bool| -> String {
            let _ = app.update(|cx| {
                handle.update(cx, |view, _, cx| {
                    let ws_id = view.state.store.active_workspace().id.clone();
                    if expand {
                        view.page_footer_expanded
                            .insert((ws_id, "doc-sync".to_owned()));
                    } else {
                        view.page_footer_expanded.clear();
                    }
                    view.state.display_language = lang.to_owned();
                    cx.notify();
                })
            });
            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.frame_snapshot().elements["desktop.page_footer.toggle"]
                            .text
                            .clone()
                    })
                    .expect("snapshot")
            })
            .expect("toggle text")
        };

        assert_eq!(label("en", false), "Show");
        assert_eq!(label("zh-Hans", false), "展示");
        assert_eq!(label("zh-Hans", true), "隐藏");
        assert_eq!(label("fr", true), "Cacher");
    }

    #[test]
    fn collapsed_footer_skips_link_scans_and_lookup_helper_matches_without_alloc() {
        let mut expanded = BTreeSet::new();
        assert!(!is_footer_expanded(&expanded, "ws-1", "doc-1"));
        expanded.insert(("ws-1".to_owned(), "doc-2".to_owned()));
        assert!(!is_footer_expanded(&expanded, "ws-1", "doc-1"));
        assert!(!is_footer_expanded(&expanded, "ws-2", "doc-2"));
        assert!(is_footer_expanded(&expanded, "ws-1", "doc-2"));

        with_test_shell(ThemeMode::Light, |view, cx, _| {
            let palette = palette_for(ThemeMode::Light);
            let ws_id = view.state.store.active_workspace().id.clone();
            let before_db = crate::doc_store::DesktopDocStore::database_backlink_work().row_builds;
            let (slot_opt, settled) = view.prepare_page_footer_slot(0, "doc-sync", palette, cx);
            assert!(slot_opt.is_some());
            assert!(settled);
            assert_eq!(
                view.page_footer_cache
                    .borrow()
                    .builds_for(&ws_id, "doc-sync"),
                0
            );
            assert_eq!(
                crate::doc_store::DesktopDocStore::database_backlink_work().row_builds,
                before_db
            );
        });
    }

    #[test]
    fn page_footer_cache_prunes_deleted_docs_in_same_workspace() {
        with_test_shell(ThemeMode::Light, |view, cx, _| {
            let palette = palette_for(ThemeMode::Light);
            let ws_id = view.state.store.active_workspace().id.clone();
            let d1 = view.state.create_new_doc(DocMode::Page);
            let d2 = view.state.create_new_doc(DocMode::Page);
            view.page_footer_expanded
                .insert((ws_id.clone(), d1.clone()));
            view.page_footer_expanded
                .insert((ws_id.clone(), d2.clone()));

            let _ = view.prepare_page_footer_slot(0, &d1, palette, cx);
            let _ = view.prepare_page_footer_slot(0, &d2, palette, cx);
            assert_eq!(view.page_footer_cache.borrow().cached_doc_count(&ws_id), 2);
            assert_eq!(view.page_footer_cache.borrow().builds_for(&ws_id, &d1), 1);
            assert_eq!(view.page_footer_cache.borrow().builds_for(&ws_id, &d2), 1);

            assert!(view.state.store.trash_doc(&d2, 100));
            assert!(view.state.store.permanently_delete_doc(&d2));

            // Even with d1 collapsed, advancing meta_rev prunes deleted d2 from PageFooterCache.
            view.page_footer_expanded
                .remove(&(ws_id.clone(), d1.clone()));
            let _ = view.prepare_page_footer_slot(0, &d1, palette, cx);
            assert_eq!(view.page_footer_cache.borrow().cached_doc_count(&ws_id), 1);
            assert_eq!(view.page_footer_cache.borrow().builds_for(&ws_id, &d2), 0);
            assert_eq!(view.page_footer_cache.borrow().builds_for(&ws_id, &d1), 1);
        });
    }

    #[test]
    fn footer_interactive_element_ids_are_unique_across_panes_groups_and_docs() {
        let mut seen = HashSet::new();
        for pane in 0..3 {
            assert!(seen.insert(footer_root_id(pane)));
            assert!(seen.insert(footer_toggle_id(pane)));
            for group in ["backlinks", "outgoing"] {
                for doc in ["doc-a", "doc-b", "doc-c"] {
                    assert!(seen.insert(link_row_element_id(pane, group, doc)));
                }
            }
        }
    }

    #[test]
    fn starter_bar_shows_only_on_empty_non_template_page_and_switches_to_edgeless() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut state =
                            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
                        let empty_id = state.create_new_doc(DocMode::Page);
                        state.open_doc_in_active_pane(&empty_id);
                        DesktopShellView::new(state, cx)
                    })
                },
            )
            .expect("desktop window")
        });
        let window = platform.windows().into_iter().next().expect("window");
        window.request_frame();
        platform.run_until_parked();

        let (has_starter, has_tpl, has_edgeless, edgeless_bounds) = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let els = &window.frame_snapshot().elements;
                    (
                        els.contains_key("desktop.page_footer.starter_bar"),
                        els.contains_key("desktop.page_footer.starter_bar.template"),
                        els.contains_key("desktop.page_footer.starter_bar.edgeless"),
                        els.get("desktop.page_footer.starter_bar.edgeless")
                            .map(|el| el.bounds),
                    )
                })
                .expect("snapshot")
        });
        assert!(has_starter, "empty non-template page must show starter bar");
        assert!(has_tpl, "starter bar must show Template badge");
        assert!(has_edgeless, "starter bar must show Edgeless badge");

        let b = edgeless_bounds.expect("edgeless bounds");
        window.simulate_click(point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
        window.request_frame();
        let mode = app.update(|cx| {
            handle
                .update(cx, |view, _, _| view.state.split.active().active_mode())
                .expect("mode")
        });
        assert_eq!(mode, DocViewMode::Edgeless);
        let default_mode = app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    let doc_id = view
                        .state
                        .split
                        .active()
                        .active_route()
                        .doc_id()
                        .expect("doc id")
                        .to_owned();
                    view.state
                        .store
                        .get_doc(&doc_id)
                        .expect("doc")
                        .meta
                        .default_mode
                })
                .expect("default_mode")
        });
        assert_eq!(
            default_mode,
            DocMode::Edgeless,
            "starter bar Edgeless badge must persist default_mode as Edgeless"
        );
    }

    #[test]
    fn starter_bar_template_applies_in_place_and_backlink_excerpt_expands_refs() {
        with_test_shell(ThemeMode::Light, |view, cx, window| {
            let store = &view.state.store;
            let excerpts = collect_backlink_excerpts(
                store,
                "doc-arch",
                "doc-sync",
                "Offline Sync Protocol v1",
                Locale::En,
            );
            assert!(
                excerpts.iter().any(|e| {
                    e.preview == "Reference: Offline Sync Protocol v1 and Release Spatial Board"
                }),
                "expected expanded ref title in backlink excerpt, got: {excerpts:?}"
            );

            // In-place template application keeps the same doc_id and hydrates template content.
            assert!(view.state.store.set_doc_is_template("doc-arch", true));
            let expected_title = view
                .state
                .store
                .get_doc("doc-arch")
                .expect("doc-arch")
                .meta
                .title
                .clone();
            let empty_id = view.state.create_new_doc(DocMode::Page);
            view.state.open_doc_in_active_pane(&empty_id);
            let applied = view.state.store.apply_template_to_empty_doc(
                "doc-arch",
                &empty_id,
                1_765_000_001_000,
            );
            assert!(applied, "apply_template_to_empty_doc must succeed");
            assert_eq!(
                view.state.split.active().active_route().doc_id(),
                Some(empty_id.as_str()),
                "in-place template apply must keep the same doc_id open"
            );
            let entry = view.state.store.get_doc(&empty_id).expect("applied doc");
            assert_eq!(entry.meta.title, expected_title);
            assert!(
                !view.state.store.doc_is_template(&empty_id),
                "applied doc must remain a regular doc, not a template"
            );
            let _ = (cx, window);
        });
    }

    #[test]
    fn footer_toasts_localize_across_languages() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
                        DesktopShellView::new(state, cx)
                    })
                },
            )
            .expect("desktop window")
        });
        let window = platform.windows().into_iter().next().expect("window");
        let check_notice =
            |lang: &str,
             trigger: fn(&mut DesktopShellView, &mut ui::Context<DesktopShellView>),
             expected: &str| {
                let _ = app.update(|cx| {
                    handle.update(cx, |view, _, cx| {
                        view.state.display_language = lang.to_owned();
                        trigger(view, cx);
                    })
                });
                window.request_frame();
                let text = app
                    .update(|cx| {
                        handle.update(cx, |_, window, _| {
                            window.frame_snapshot().elements["desktop.notify.card.0"]
                                .text
                                .clone()
                        })
                    })
                    .expect("notification snapshot");
                assert_eq!(text.as_deref(), Some(expected), "{lang}");
            };

        check_notice(
            "zh-Hans",
            |shell, cx| {
                shell.notify_workspace_move_complete(cx);
            },
            "工作区已迁移至 AFFiNE Cloud",
        );
        check_notice(
            "fr",
            |shell, cx| {
                shell.notify_copied_link(cx);
            },
            "Lien copié dans le presse-papier",
        );
    }

    #[test]
    fn empty_bidirectional_links_panel_omits_placeholder_rows() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
                        DesktopShellView::new(state, cx)
                    })
                },
            )
            .expect("desktop window")
        });
        let window = platform.windows().into_iter().next().expect("window");
        let (empty_doc, src_doc, dst_doc) = app
            .update(|cx| {
                handle.update(cx, |view, _, cx| {
                    let empty_doc = view.state.create_new_doc(DocMode::Page);
                    let src_doc = view.state.create_new_doc(DocMode::Page);
                    let dst_doc = view.state.create_new_doc(DocMode::Page);
                    assert!(
                        view.state
                            .store
                            .link_child_doc(&src_doc, &dst_doc, 1_796_688_000_000),
                        "linking src -> dst should succeed"
                    );
                    cx.notify();
                    (empty_doc, src_doc, dst_doc)
                })
            })
            .expect("create test docs");

        let measure = |target_id: &str, expected_bl: usize, expected_out: usize| {
            let estimated = app
                .update(|cx| {
                    handle.update(cx, |view, _, cx| {
                        let ws_id = view.state.store.active_workspace().id.clone();
                        view.state.open_doc_in_active_pane(target_id);
                        view.page_footer_expanded
                            .insert((ws_id, target_id.to_owned()));
                        let palette = crate::palette_for(ThemeMode::Light);
                        let (slot, _) = view.prepare_page_footer_slot(0, target_id, palette, cx);
                        let height = f32::from_bits(slot.expect("expanded footer slot").key.0);
                        cx.notify();
                        height
                    })
                })
                .expect("prepare footer slot");
            let expected_links_height = COLLAPSED_HEIGHT
                + 16.0
                + (SECTION_HEADER_HEIGHT * 2.0)
                + ((expected_bl + expected_out) as f32 * LINK_ROW_HEIGHT)
                + 12.0;
            let expected_with_starter = STARTER_BAR_HEIGHT + 8.0 + expected_links_height;
            assert!(
                (estimated - expected_links_height).abs() < 0.01
                    || (estimated - expected_with_starter).abs() < 0.01,
                "estimated footer height ({estimated}) for {target_id} (bl={expected_bl}, out={expected_out}) must omit placeholder rows (expected {expected_links_height} or {expected_with_starter})"
            );

            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let elements = &window.frame_snapshot().elements;
                        assert!(
                            elements.contains_key("desktop.page_footer"),
                            "expected desktop.page_footer in frame snapshot"
                        );
                        let bl_group = &elements["desktop.page_footer.backlinks_group"];
                        let out_group = &elements["desktop.page_footer.outgoing_group"];
                        assert_eq!(
                            bl_group.text.as_deref(),
                            Some(format!("Backlinks · {expected_bl}").as_str())
                        );
                        assert_eq!(
                            out_group.text.as_deref(),
                            Some(format!("Outgoing links · {expected_out}").as_str())
                        );
                        if expected_bl == 0 {
                            assert!(
                                !elements
                                    .keys()
                                    .any(|k| k.starts_with("desktop.page_footer.backlink.")),
                                "empty backlinks section must not render any link rows"
                            );
                            assert!(
                                bl_group.bounds.height < SECTION_HEADER_HEIGHT + LINK_ROW_HEIGHT,
                                "empty backlinks section height ({}) must not include a placeholder row",
                                bl_group.bounds.height
                            );
                        }
                        if expected_out == 0 {
                            assert!(
                                !elements
                                    .keys()
                                    .any(|k| k.starts_with("desktop.page_footer.outgoing.")),
                                "empty outgoing section must not render any link rows"
                            );
                            assert!(
                                out_group.bounds.height < SECTION_HEADER_HEIGHT + LINK_ROW_HEIGHT,
                                "empty outgoing section height ({}) must not include a placeholder row",
                                out_group.bounds.height
                            );
                        }
                        (bl_group.bounds.height, out_group.bounds.height)
                    })
                    .expect("rendered group heights")
            })
        };

        // 1. Both sides empty.
        let (empty_bl_h, empty_out_h) = measure(&empty_doc, 0, 0);
        // 2. Only Backlinks empty (src -> dst: bl == 0, out == 1).
        let (src_bl_h, src_out_h) = measure(&src_doc, 0, 1);
        assert!(
            (src_bl_h - empty_bl_h).abs() < 1.0,
            "backlinks-only-empty rendered height ({src_bl_h}) should match both-empty ({empty_bl_h})"
        );
        assert!(
            src_out_h >= empty_out_h + LINK_ROW_HEIGHT - 4.0,
            "non-empty outgoing section ({src_out_h}) should grow by one link row over empty ({empty_out_h})"
        );
        // 3. Only Outgoing links empty (dst <- src: bl == 1, out == 0).
        let (dst_bl_h, dst_out_h) = measure(&dst_doc, 1, 0);
        assert!(
            (dst_out_h - empty_out_h).abs() < 1.0,
            "outgoing-only-empty rendered height ({dst_out_h}) should match both-empty ({empty_out_h})"
        );
        assert!(
            dst_bl_h >= empty_bl_h + LINK_ROW_HEIGHT - 4.0,
            "non-empty backlinks section ({dst_bl_h}) should grow by one link row over empty ({empty_bl_h})"
        );
    }
}
