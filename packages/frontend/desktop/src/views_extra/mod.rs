//! Desktop explorer routes and document side panels.

mod doc_order;
mod docs_explorer;
mod history_modal;
pub(crate) mod illustrations;
mod invite_modal;
mod journals;
pub(crate) mod masonry;
pub(crate) mod notifications;
mod outline_rail;
mod public_reader;
mod right_sidebar;
mod scroll;
mod trash;

pub(crate) use docs_explorer::{
    Destination, ExplorerOrderLru, render_doc_list_view, text_field::TextField,
};
pub(crate) use history_modal::{date_time, render_history_modal, short_date_and_clock};
pub(crate) use invite_modal::render_invite_modal;
pub(crate) use journals::{LocalZone, duplicate_tag, render_journals};
pub(crate) use outline_rail::{OutlineRailSlot, render_outline_rail};
pub(crate) use public_reader::render_public_doc_reader;
pub use right_sidebar::WORKBENCH_SIDEBAR_WIDTH;
pub(crate) use right_sidebar::{
    OutlineHeaderState, OutlineProjectionCache, OutlineScrollMap, PageHeaderBacklinks,
    PageHeaderMenuScroll, PropertyValueField, RightSidebarProjection, RightSidebarProjectionKey,
    RightSidebarView, mount_retained_doc_inspector, render_doc_info_body, render_doc_inspector,
    render_page_header_database_backlinks, render_page_header_date_value,
    render_page_header_journal_calendar, render_page_header_property_editor,
};
use scroll::vertical_scroll;
pub(crate) use trash::{
    TRASH_FOOTER_HEIGHT, can_manage_trash, capture_trash_confirm_key, has_active_trash_confirm,
    render_trash_footer, render_trash_view,
};

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
};

use ui::{
    App, Context, Div, ElementId, Entity, EntityId, Global, InteractiveElement, ParentElement,
    Stateful, Styled, WeakEntity, div, px, svg,
};

use crate::{DesktopPalette, split_view::DesktopRoute, workbench::DesktopShellView};

/// Tells if one explorer modal over the whole window shows. `None` means that the modal closed or
/// that its state is gone, and the registry then forgets the probe.
type ModalProbe = Box<dyn Fn(&DesktopShellView, &App) -> Option<bool>>;

/// The open explorer modals of each shell, by the entity of the modal state. The workbench keys
/// and the new document commands stop while one of them shows.
#[derive(Default)]
struct ExplorerModals(
    HashMap<EntityId, (WeakEntity<DesktopShellView>, HashMap<EntityId, ModalProbe>)>,
);

impl Global for ExplorerModals {}

/// Records the open modal `modal` over the window of `shell`. It also forgets the modals of the
/// shells that are gone.
fn register_explorer_modal(
    shell: &Entity<DesktopShellView>,
    modal: EntityId,
    probe: impl Fn(&DesktopShellView, &App) -> Option<bool> + 'static,
    app: &mut App,
) {
    let modals = &mut app.default_global::<ExplorerModals>().0;
    modals.retain(|_, (owner, _)| owner.upgrade().is_some());
    modals
        .entry(shell.entity_id())
        .or_insert_with(|| (shell.downgrade(), HashMap::new()))
        .1
        .insert(modal, Box::new(probe));
}

/// Whether an explorer modal over the whole window (`Save as New Collection`, the collection
/// `New doc` confirmation, or `Delete doc?`) shows in a visible pane of `shell`.
pub(crate) fn has_active_explorer_modal(
    shell: &DesktopShellView,
    cx: &mut Context<DesktopShellView>,
) -> bool {
    if !cx.has_global::<ExplorerModals>() {
        return false;
    }
    let shell_id = cx.entity_id();
    let Some((owner, mut probes)) = cx.global_mut::<ExplorerModals>().0.remove(&shell_id) else {
        return false;
    };
    let mut shows = false;
    probes.retain(|_, probe| {
        probe(shell, cx)
            .inspect(|visible| shows |= visible)
            .is_some()
    });
    if !probes.is_empty() {
        cx.global_mut::<ExplorerModals>()
            .0
            .insert(shell_id, (owner, probes));
    }
    shows
}

pub(crate) trait PaneKeyName {
    fn into_shared(self) -> ui::SharedString;
}

impl PaneKeyName for &'static str {
    #[inline]
    fn into_shared(self) -> ui::SharedString {
        ui::SharedString::new_static(self)
    }
}

impl PaneKeyName for &String {
    #[inline]
    fn into_shared(self) -> ui::SharedString {
        ui::SharedString::from(self)
    }
}

#[derive(Clone)]
struct PaneLocation {
    workspace: String,
    pane: u64,
    tab: u64,
    route: DesktopRoute,
}

impl PaneLocation {
    fn read(shell: &DesktopShellView, pane_idx: usize) -> Option<Self> {
        let pane = shell.state.split.panes.get(pane_idx)?;
        Some(Self {
            workspace: shell.state.store.active_workspace().id.clone(),
            pane: pane.id,
            tab: pane.active_tab().id,
            route: pane.active_route().clone(),
        })
    }

    fn tab_key(&self, name: impl PaneKeyName) -> ElementId {
        let mut hasher = DefaultHasher::new();
        self.workspace.hash(&mut hasher);
        self.pane.hash(&mut hasher);
        self.tab.hash(&mut hasher);
        ElementId::NamedInteger(name.into_shared(), hasher.finish())
    }

    fn key(&self, name: impl PaneKeyName) -> ElementId {
        let mut hasher = DefaultHasher::new();
        self.workspace.hash(&mut hasher);
        self.pane.hash(&mut hasher);
        self.tab.hash(&mut hasher);
        match &self.route {
            DesktopRoute::Doc(id) => {
                0_u8.hash(&mut hasher);
                id.hash(&mut hasher);
            }
            DesktopRoute::AllDocs => 1_u8.hash(&mut hasher),
            DesktopRoute::Journals => 2_u8.hash(&mut hasher),
            DesktopRoute::Collection(id) => {
                3_u8.hash(&mut hasher);
                id.hash(&mut hasher);
            }
            DesktopRoute::Tag(tag) => {
                4_u8.hash(&mut hasher);
                tag.hash(&mut hasher);
            }
            DesktopRoute::Trash => 5_u8.hash(&mut hasher),
            DesktopRoute::Contributed(id) => {
                6_u8.hash(&mut hasher);
                id.hash(&mut hasher);
            }
        }
        ElementId::NamedInteger(name.into_shared(), hasher.finish())
    }

    fn pane_index(&self, shell: &DesktopShellView) -> Option<usize> {
        if self.workspace != shell.state.store.active_workspace().id {
            return None;
        }
        shell.state.split.panes.iter().position(|pane| {
            pane.id == self.pane
                && pane.active_tab().id == self.tab
                && pane.active_route() == &self.route
        })
    }
}

fn button(
    id: impl Into<ElementId>,
    label: impl Into<ui::SharedString>,
    palette: DesktopPalette,
    enabled: bool,
) -> Stateful<Div> {
    button_with_fill(id, label, palette, enabled, None)
}

fn button_with_fill(
    id: impl Into<ElementId>,
    label: impl Into<ui::SharedString>,
    palette: DesktopPalette,
    enabled: bool,
    fill: Option<ui::Hsla>,
) -> Stateful<Div> {
    let mut element = div()
        .id(id)
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .justify_center()
        .min_h(px(28.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .text_size(px(13.0))
        .text_color(if enabled {
            palette.text_primary
        } else {
            palette.text_muted
        })
        .child(label.into());
    if let Some(fill) = fill {
        element = element.bg(fill).text_color(ui::white());
    }
    if enabled {
        element
            .tab_stop(true)
            .cursor_pointer()
            .hover(move |style| match fill {
                Some(fill) => style.bg(fill).opacity(0.9),
                None => style.bg(palette.hover_color),
            })
    } else {
        element.opacity(0.55)
    }
}

fn menu_button(
    id: &'static str,
    label: impl Into<ui::SharedString>,
    palette: DesktopPalette,
    enabled: bool,
) -> Stateful<Div> {
    button(id, label, palette, enabled).gap(px(3.0)).child(
        svg()
            .data(ui_tokens::icons::ARROW_DOWN_SMALL.svg.as_bytes())
            .size(px(12.0))
            .text_color(palette.text_muted),
    )
}

fn selection_icon(selected: bool, palette: DesktopPalette) -> ui::Svg {
    let icon = if selected {
        ui_tokens::icons::CHECKBOX_CHECKED_LINEAR
    } else {
        ui_tokens::icons::CHECKBOX_UNCHECKED
    };
    svg()
        .data(icon.svg.as_bytes())
        .size(px(16.0))
        .flex_shrink(0.0)
        .text_color(if selected {
            palette.accent
        } else {
            palette.text_muted
        })
}

fn max_width<S: Styled>(mut element: S, width: impl Into<ui::Length>) -> S {
    element.style().max_size.width = Some(width.into());
    element
}

fn created_at(store: &crate::doc_store::DesktopDocStore, id: &str) -> Option<i64> {
    let id = affine_store::directory::DocId::new(id).ok()?;
    let entry = store.directory.get_doc(&id).ok()??;
    normalize_timestamp(entry.create_date_ms)
}

pub(crate) fn normalize_timestamp(timestamp: i64) -> Option<i64> {
    match timestamp {
        // Early desktop workspaces stored ten-digit Unix timestamps in millisecond fields.
        1_000_000_000..=9_999_999_999 => Some(timestamp * 1_000),
        1.. => Some(timestamp),
        _ => None,
    }
}

fn display_time(ms: Option<i64>) -> String {
    ms.and_then(normalize_timestamp).map_or_else(
        || "—".into(),
        |value| {
            let days = value.div_euclid(86_400_000);
            let rem_ms = value.rem_euclid(86_400_000);
            let (y, m, d) = blocksuite_editor::block_flow::civil_from_days(days);
            let hh = rem_ms / 3_600_000;
            let mm = (rem_ms % 3_600_000) / 60_000;
            blocksuite_editor::database::isolate_ltr(&format!(
                "{y:04}/{m:02}/{d:02} {hh:02}:{mm:02}"
            ))
        },
    )
}

fn resolve_tag_color(
    tag: &str,
    store: &crate::doc_store::DesktopDocStore,
    theme: ui_tokens::ThemeMode,
) -> u32 {
    let tokens = crate::theme_tokens_for(theme);
    store
        .views()
        .tag(tag)
        .map(|tag| tag.color(tokens))
        .or_else(|| store.tag_colors.get(tag).copied())
        .unwrap_or(crate::doc_store::DesktopDocStore::FALLBACK_TAG_RGB)
}

pub(crate) fn update_tag(
    state: &mut crate::state::DesktopAppState,
    id: &str,
    tag: &str,
    add: bool,
) -> bool {
    if state.store.is_readonly_sqlite() {
        return false;
    }
    let Some(fallback) = state
        .store
        .docs
        .get(id)
        .filter(|entry| !entry.meta.trashed)
        .map(|entry| entry.meta.tags.clone())
    else {
        return false;
    };
    let now = state.next_timestamp_ms();
    let Some(tags) = state.store.mutate_doc_tags(id, now, &fallback, |tags| {
        if add {
            if !tags.iter().any(|existing| existing == tag) {
                tags.push(tag.to_owned());
            }
        } else {
            tags.retain(|existing| existing != tag);
        }
    }) else {
        return false;
    };
    if let Some(entry) = state.store.docs.get_mut(id) {
        entry.meta.tags = tags;
        state.store.touch_meta();
    }
    true
}

#[cfg(test)]
pub(crate) fn set_test_explorer_modal(
    shell: &Entity<DesktopShellView>,
    modal: EntityId,
    active: bool,
    app: &mut App,
) {
    register_explorer_modal(shell, modal, move |_, _| Some(active), app);
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod location_tests {
    use std::collections::HashSet;

    use super::PaneLocation;
    use crate::split_view::DesktopRoute;

    #[test]
    fn pane_location_keys_distinguish_routes_and_accept_static_and_owned_names() {
        let routes = [
            DesktopRoute::Doc("doc-a".into()),
            DesktopRoute::Doc("doc-b".into()),
            DesktopRoute::AllDocs,
            DesktopRoute::Journals,
            DesktopRoute::Collection("col-1".into()),
            DesktopRoute::Tag("tag-1".into()),
            DesktopRoute::Trash,
            DesktopRoute::Contributed("contrib.x".into()),
        ];
        let mut keys = HashSet::new();
        let owned_prefix = String::from("desktop.pane.1.topbar");
        for route in routes {
            let loc = PaneLocation {
                workspace: "ws-1".into(),
                pane: 1,
                tab: 2,
                route,
            };
            assert!(keys.insert(loc.key("desktop.explorer.state")));
            assert!(keys.insert(loc.key(&owned_prefix)));
        }
        let loc_a = PaneLocation {
            workspace: "ws-1".into(),
            pane: 1,
            tab: 2,
            route: DesktopRoute::AllDocs,
        };
        let loc_b = PaneLocation {
            workspace: "ws-1".into(),
            pane: 1,
            tab: 3,
            route: DesktopRoute::AllDocs,
        };
        assert_ne!(
            loc_a.tab_key("desktop.explorer.overview"),
            loc_b.tab_key("desktop.explorer.overview")
        );
        assert_ne!(loc_a.tab_key(&owned_prefix), loc_b.tab_key(&owned_prefix));
    }
}
