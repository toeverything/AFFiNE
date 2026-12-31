//! Retained right-sidebar view, outline projection cache, and explicit projection key.

use std::{cell::RefCell, rc::Rc};

use ui::{
    AnyElement, Context, Entity, IntoElement, Render, SharedString, StyleRefinement, Styled,
    WeakEntity, Window, div, px,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    available_tabs, build_right_sidebar_element, build_right_sidebar_from_projection,
    effective_tab,
    outline::{CachedHeading, OutlineHeaderState, OutlineScrollMap},
    tab_meta_from_shell,
};
use crate::{
    DesktopFlexExt, DesktopPalette, SidebarTabPlacement, WorkspaceKind,
    doc_store::{DesktopDocStore, OutlineHeading},
    split_view::{DocViewMode, PaneId},
    workbench::{DesktopShellView, DocInspectorTab},
};

/// Cached outline headings synced by `DesktopShellView` so `OutlinePanel` never reads the shell
/// or editor entities while rendering, and body edits without heading changes keep `headings_rev`
/// constant.
#[derive(Default)]
pub(crate) struct OutlineProjectionCache {
    workspace: String,
    doc: String,
    rev: Option<(u64, u64)>,
    headings: Rc<[OutlineHeading]>,
    rows: Rc<[CachedHeading]>,
    headings_rev: u64,
}

impl OutlineProjectionCache {
    pub(super) fn sync(
        &mut self,
        store: &DesktopDocStore,
        doc_id: &str,
    ) -> (u64, Rc<[CachedHeading]>) {
        if store.sync_outline_headings(
            doc_id,
            &mut self.workspace,
            &mut self.doc,
            &mut self.rev,
            &mut self.headings,
        ) {
            self.rows = self
                .headings
                .iter()
                .map(|h| CachedHeading {
                    block_id: SharedString::new(&h.block_id),
                    level: h.level,
                    text: SharedString::new(&h.text),
                })
                .collect::<Vec<_>>()
                .into();
            self.headings_rev = self.headings_rev.wrapping_add(1);
        }
        (self.headings_rev, Rc::clone(&self.rows))
    }
}

/// Pure projected data rendered by `RightSidebarView` without ever reading `DesktopShellView`
/// or `PlaygroundView` during `render`.
pub(crate) struct RightSidebarProjection {
    pub(super) tabs: Vec<(DocInspectorTab, (&'static str, &'static str, &'static [u8]))>,
    pub(super) effective: Option<DocInspectorTab>,
    pub(super) width: f32,
    pub(super) workspace_id: String,
    pub(super) doc_id: Option<String>,
    pub(super) pane_id: PaneId,
    pub(super) pane_tab_id: u64,
    pub(super) writable: bool,
    pub(super) rows: Rc<[CachedHeading]>,
    pub(super) header_state: Entity<OutlineHeaderState>,
    pub(super) scroll_map: Entity<OutlineScrollMap>,
    pub(super) locale: Locale,
    pub(super) theme: ThemeMode,
    pub(super) direction: ui::Direction,
    pub(super) palette: DesktopPalette,
}

/// Explicit projection key covering every visual and semantic input to the right sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RightSidebarProjectionKey {
    tab: DocInspectorTab,
    effective: Option<DocInspectorTab>,
    tabs: Vec<DocInspectorTab>,
    tab_labels: Vec<(&'static str, &'static str)>,
    width_bits: u32,
    workspace_id: String,
    workspace_kind: WorkspaceKind,
    doc_id: Option<String>,
    pane_id: PaneId,
    pane_tab_id: u64,
    mode: DocViewMode,
    readonly: bool,
    writable: bool,
    outline_headings_rev: u64,
    theme: ThemeMode,
    direction: ui::Direction,
    display_language: String,
}

/// Persistent retained child view for the desktop right sidebar.
pub(crate) struct RightSidebarView {
    shell: WeakEntity<DesktopShellView>,
    signal: Entity<()>,
    right_slot: Rc<RefCell<Option<RightSidebarProjection>>>,
    #[cfg(test)]
    render_count: u64,
}

impl RightSidebarView {
    pub(crate) fn new(
        shell: WeakEntity<DesktopShellView>,
        signal: Entity<()>,
        right_slot: Rc<RefCell<Option<RightSidebarProjection>>>,
    ) -> Self {
        Self {
            shell,
            signal,
            right_slot,
            #[cfg(test)]
            render_count: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn render_count(&self) -> u64 {
        self.render_count
    }

    #[cfg(test)]
    pub(crate) fn reset_render_count(&mut self) {
        self.render_count = 0;
    }
}

impl Render for RightSidebarView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = self.signal.read(cx);
        #[cfg(test)]
        {
            self.render_count += 1;
        }
        let slot = self.right_slot.borrow();
        let Some(projection) = slot.as_ref() else {
            return div().into_any_element();
        };
        build_right_sidebar_from_projection(projection, &self.shell)
    }
}

/// Mount the docked right sidebar through the persistent retained `RightSidebarView`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn mount_retained_doc_inspector(
    tab: DocInspectorTab,
    doc_id: Option<&str>,
    width: f32,
    settled: bool,
    direction: ui::Direction,
    shell: &mut DesktopShellView,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let pane = shell.state.split.active();
    let pane_id = pane.id;
    let pane_tab_id = pane.active_tab().id;
    let mode = pane.active_mode();
    let route = pane.active_route().clone();
    let resolved_doc = doc_id.or_else(|| route.doc_id());
    let mut tabs = available_tabs(&route).to_vec();
    if let Some(doc) = resolved_doc {
        if shell.comments_available(doc) {
            tabs.push(DocInspectorTab::Comments);
        }
        let scope = shell.doc_scope(doc);
        let contributed = |placement| {
            (shell.contributions.shown_tabs(&scope, placement, cx))
                .map(|t| DocInspectorTab::Contributed(t.id))
                .collect::<Vec<_>>()
        };
        tabs.splice(0..0, contributed(SidebarTabPlacement::BeforeBuiltIn));
        tabs.extend(contributed(SidebarTabPlacement::AfterBuiltIn));
    }
    let effective = tabs
        .contains(&tab)
        .then_some(tab)
        .or_else(|| effective_tab(&route, tab));

    #[cfg(test)]
    let force_direct = !shell.retained_sidebars.retain_sidebars;
    #[cfg(not(test))]
    let force_direct = false;

    let outline_sorting = effective == Some(DocInspectorTab::Outline)
        && shell.retained_sidebars.outline_sorting_enabled();

    // Fail-open while transitioning, while Outline sorting/notes view is open (which reads
    // shell for note card previews), or while showing non-outline tabs (including Contributed
    // views so `RightSidebarView` never retains a strong `AnyView` handle).
    let fail_open = force_direct
        || !settled
        || outline_sorting
        || matches!(
            effective,
            Some(
                DocInspectorTab::Info
                    | DocInspectorTab::Frame
                    | DocInspectorTab::Comments
                    | DocInspectorTab::Journal
                    | DocInspectorTab::Contributed(_)
            )
        );
    if fail_open {
        shell.retained_sidebars.clear_right();
        return build_right_sidebar_element(
            tab,
            resolved_doc,
            width,
            direction,
            shell,
            palette,
            cx,
        );
    }

    let readonly = resolved_doc.map_or_else(
        || shell.is_workspace_readonly(),
        |doc| shell.is_pane_readonly(pane_id, pane_tab_id, doc),
    );
    let (writable, outline_headings_rev, rows) = if effective == Some(DocInspectorTab::Outline)
        && let Some(doc) = resolved_doc
    {
        let writable = shell.editor_host().pane_page_writable(pane_id, doc) && !readonly;
        let (headings_rev, rows) = shell
            .retained_sidebars
            .outline_cache
            .sync(&shell.state.store, doc);
        (writable, headings_rev, rows)
    } else {
        (false, 0, Rc::from([]))
    };

    let locale = shell.state.locale();
    let workspace = shell.state.store.active_workspace();
    let workspace_id = &workspace.id;
    let workspace_kind = workspace.kind;
    let width_bits = width.to_bits();

    let key_matches = shell
        .retained_sidebars
        .right_key
        .as_ref()
        .is_some_and(|cached| {
            cached.tab == tab
                && cached.effective == effective
                && cached.width_bits == width_bits
                && cached.pane_id == pane_id
                && cached.pane_tab_id == pane_tab_id
                && cached.mode == mode
                && cached.readonly == readonly
                && cached.writable == writable
                && cached.outline_headings_rev == outline_headings_rev
                && cached.theme == shell.state.theme
                && cached.direction == direction
                && cached.workspace_kind == workspace_kind
                && cached.workspace_id == *workspace_id
                && cached.doc_id.as_deref() == resolved_doc
                && cached.display_language == shell.state.display_language
                && cached.tabs == tabs
                && cached.tab_labels.iter().copied().eq(tabs.iter().map(|&t| {
                    let (id, label, _) = tab_meta_from_shell(t, shell, locale);
                    (id, label)
                }))
        });

    if !key_matches {
        let tab_metas: Vec<(DocInspectorTab, (&'static str, &'static str, &'static [u8]))> = tabs
            .iter()
            .map(|&t| (t, tab_meta_from_shell(t, shell, locale)))
            .collect();
        let tab_labels = tab_metas
            .iter()
            .map(|(_, (id, label, _))| (*id, *label))
            .collect();
        let workspace_owned = shell.state.store.active_workspace().id.clone();
        let doc_owned = resolved_doc.map(ToOwned::to_owned);
        shell.retained_sidebars.right_key = Some(RightSidebarProjectionKey {
            tab,
            effective,
            tabs,
            tab_labels,
            width_bits,
            workspace_id: workspace_owned.clone(),
            workspace_kind,
            doc_id: doc_owned.clone(),
            pane_id,
            pane_tab_id,
            mode,
            readonly,
            writable,
            outline_headings_rev,
            theme: shell.state.theme,
            direction,
            display_language: shell.state.display_language.clone(),
        });
        let projection = RightSidebarProjection {
            tabs: tab_metas,
            effective,
            width,
            workspace_id: workspace_owned,
            doc_id: doc_owned,
            pane_id,
            pane_tab_id,
            writable,
            rows,
            header_state: shell.retained_sidebars.outline_header_state.clone(),
            scroll_map: shell.retained_sidebars.outline_scroll_map.clone(),
            locale,
            theme: shell.state.theme,
            direction,
            palette,
        };
        *shell.retained_sidebars.right_slot.borrow_mut() = Some(projection);
        ui::App::notify(cx, shell.retained_sidebars.right_signal.entity_id());
    }

    let mut style = StyleRefinement::default()
        .w(px(width))
        .h_full()
        .flex_shrink(0.0);
    style.max_size.width = Some(ui::relative(1.0).into());
    shell
        .retained_sidebars
        .right_view
        .clone()
        .cached(style)
        .into_any_element()
}
