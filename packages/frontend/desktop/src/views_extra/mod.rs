//! Desktop explorer routes and document side panels.

mod doc_order;
mod docs_explorer;
mod history_modal;
mod invite_modal;
mod journals;
mod outline_rail;
mod public_reader;
mod right_sidebar;
mod scroll;
mod trash;

pub(crate) use docs_explorer::render_doc_list_view;
pub(crate) use history_modal::render_history_modal;
pub(crate) use invite_modal::render_invite_modal;
pub(crate) use journals::render_journals;
pub(crate) use outline_rail::render_outline_rail;
pub(crate) use public_reader::render_public_doc_reader;
pub use right_sidebar::WORKBENCH_SIDEBAR_WIDTH;
pub(crate) use right_sidebar::{render_doc_info_body, render_doc_inspector};
use scroll::vertical_scroll;
pub(crate) use trash::{
    TRASH_FOOTER_HEIGHT, capture_trash_confirm_key, render_trash_footer, render_trash_view,
};

use ui::{Div, ElementId, InteractiveElement, ParentElement, Stateful, Styled, div, px, svg};

use crate::{DesktopPalette, split_view::DesktopRoute, workbench::DesktopShellView};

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

    fn tab_key(&self, name: &str) -> ui::SharedString {
        format!("{name}.{}/{}/{}", self.workspace, self.pane, self.tab).into()
    }

    fn key(&self, name: &str) -> ui::SharedString {
        format!("{}.{:?}", self.tab_key(name), self.route).into()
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

fn normalize_timestamp(timestamp: i64) -> Option<i64> {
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
        |value| blocksuite_editor::database::format_database_created_time(value, 0),
    )
}

/// Dot color of a tag that has no color yet, such as a tag that a peer added
/// before its definition arrived.
const FALLBACK_TAG_RGB: u32 = 0x64748b;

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
        .unwrap_or(FALLBACK_TAG_RGB)
}

fn tag_chip(tag: &str, color: u32, palette: DesktopPalette) -> Div {
    let dot = ui::rgb(color & 0x00ff_ffff);
    max_width(div(), ui::relative(1.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(6.0))
        .bg(palette.bg_pill)
        .text_size(px(11.0))
        .text_color(palette.text_secondary)
        .child(
            div()
                .size(px(6.0))
                .flex_shrink(0.0)
                .rounded(px(3.0))
                .bg(dot),
        )
        .child(div().truncate().child(tag.to_owned()))
}

fn update_tag(state: &mut crate::state::DesktopAppState, id: &str, tag: &str, add: bool) -> bool {
    let store = &mut state.store;
    if store.is_readonly_sqlite() {
        return false;
    }
    let Some(entry) = store.docs.get(id).filter(|entry| !entry.meta.trashed) else {
        return false;
    };
    let mut tags = entry.meta.tags.clone();
    match (add, tags.iter().position(|existing| existing == tag)) {
        (true, None) => tags.push(tag.to_owned()),
        (false, Some(index)) => {
            tags.remove(index);
        }
        _ => return true,
    }
    state.logical_clock_ms += 10;
    let now = state.logical_clock_ms;
    if let Some(Err(_)) =
        store.with_session(now, |session| session.set_document_tags(id, &tags, now))
    {
        return false;
    }
    if store.directory.db().root().is_meta_initialized()
        && store.directory.db_mut().set_page_tags(id, &tags).is_err()
    {
        return false;
    }
    if let Some(entry) = store.docs.get_mut(id) {
        entry.meta.tags = tags;
        store.touch_meta();
    }
    true
}

#[cfg(test)]
mod tests;
