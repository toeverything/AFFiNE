//! Rendering implementation for `WorkspacePropertiesTable`.

use affine_i18n::Key;
use ui::{
    AnyElement, Bounds, Div, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, WeakEntity, canvas, div, fill, px,
    size,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{
    BOTTOM_PADDING, CELL_PADDING, DIVIDER_HEIGHT, NAME_WIDTH, ROW_GAP, ROW_HEIGHT, TableSnapshot,
};
use crate::{
    DesktopFlexExt, DocInspectorTab, theme_color, theme_tokens_for,
    views_extra::render_page_header_database_backlinks,
    workbench::{
        DesktopShellView,
        page_header::{
            HeaderTarget, PageHeaderOverlayKind, PropertiesTableState,
            property_cells::{Edit, row_icon, toggle_icon},
            property_rows::PropertyRow,
        },
    },
};

pub(crate) struct Table<'a> {
    pub(crate) target: &'a HeaderTarget,
    pub(crate) snapshot: &'a TableSnapshot,
    pub(crate) shell: &'a WeakEntity<DesktopShellView>,
    pub(crate) direction: ui::Direction,
    pub(crate) locale: Locale,
    text_secondary: Hsla,
    pub(crate) text_tertiary: Hsla,
    pub(crate) icon_primary: Hsla,
    pub(crate) icon_secondary: Hsla,
    divider: Hsla,
}

impl<'a> Table<'a> {
    pub(super) fn new(
        target: &'a HeaderTarget,
        snapshot: &'a TableSnapshot,
        shell: &'a WeakEntity<DesktopShellView>,
        direction: ui::Direction,
    ) -> Self {
        let tokens = theme_tokens_for(snapshot.theme);
        let color = |name| theme_color(tokens, name, tokens.text_secondary);
        Self {
            target,
            snapshot,
            shell,
            direction,
            locale: snapshot.locale,
            text_secondary: color("--affine-v2-text-secondary"),
            text_tertiary: color("--affine-v2-text-tertiary"),
            icon_primary: color("--affine-v2-icon-primary"),
            icon_secondary: color("--affine-v2-icon-secondary"),
            divider: color("--affine-v2-layer-insideBorder-border"),
        }
    }

    pub(super) fn render(
        &self,
        state: Option<PropertiesTableState>,
        rows: &[PropertyRow],
    ) -> AnyElement {
        let mut root = div()
            .flex()
            .flex_col()
            .w_full()
            .pb(px(BOTTOM_PADDING))
            .text_size(px(14.0))
            .line_height(px(22.0))
            .text_color(self.target.palette.text_primary)
            .child(self.header(state));
        if let Some(state) = state {
            root = root
                .child(
                    div()
                        .id(self.target.element_id("page_header.properties"))
                        .snapshot(
                            self.target.snapshot("properties"),
                            Some(ui::snap_id!("desktop.workbench")),
                        )
                        .flex()
                        .flex_col()
                        .w_full()
                        .gap(px(ROW_GAP))
                        .child(self.section_header(state))
                        .children((!state.section_collapsed).then(|| self.section(state, rows))),
                )
                .child(self.divider().mt(px(ROW_GAP)))
                .children(
                    self.snapshot
                        .backlinks
                        .clone()
                        .zip(self.shell.upgrade())
                        .map(|(backlinks, shell)| {
                            render_page_header_database_backlinks(
                                shell,
                                self.target.doc_id.clone(),
                                self.snapshot.workspace.clone(),
                                (self.target.pane_id, self.target.tab_id),
                                self.target.palette,
                                backlinks,
                            )
                        }),
                );
        }
        root.into_any_element()
    }

    /// A line of one device pixel and the gap below it.
    fn divider(&self) -> Div {
        let color = self.divider;
        div()
            .w_full()
            .h(px(DIVIDER_HEIGHT))
            .flex_shrink(0.0)
            .mb(px(ROW_GAP))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let height = px(1.0 / window.scale_factor());
                        let line = Bounds::new(bounds.origin, size(bounds.size.width, height));
                        window.paint_quad(fill(line, color));
                    },
                )
                .size_full(),
            )
    }

    /// An element with a pane-scoped ID that takes part in frame snapshots.
    pub(crate) fn part(&self, part: &'static str) -> Stateful<Div> {
        div().id(self.target.element_id(part)).snapshot(
            self.target.snapshot(part),
            Some(ui::snap_id!("desktop.workbench")),
        )
    }

    /// Store `next` as the table state on a click.
    fn set_state_on_click(
        &self,
        element: Stateful<Div>,
        next: Option<PropertiesTableState>,
    ) -> Stateful<Div> {
        let target = self.target.clone();
        let shell = self.shell.clone();
        element.cursor_pointer().on_click(move |_, _, app| {
            let _ = shell.update(app, |this, cx| {
                this.set_properties_table(target.pane_id, target.tab_id, &target.doc_id, next);
                cx.notify();
            });
        })
    }

    /// Change the document on a click, unless the page became read-only.
    pub(crate) fn edit_on_click(&self, element: Stateful<Div>, edit: Edit) -> Stateful<Div> {
        let target = self.target.clone();
        let shell = self.shell.clone();
        element.cursor_pointer().on_click(move |_, _, app| {
            let _ = shell.update(app, |this, cx| {
                if this.is_pane_readonly(target.pane_id, target.tab_id, &target.doc_id) {
                    return;
                }
                this.sync_editors(cx);
                let prev_mode = this
                    .state
                    .store
                    .get_doc(&target.doc_id)
                    .map(|doc| doc.meta.default_mode);
                if edit(&mut this.state.store, &target.doc_id) {
                    if let Some(next_mode) = this
                        .state
                        .store
                        .get_doc(&target.doc_id)
                        .map(|doc| doc.meta.default_mode)
                        .filter(|next| Some(*next) != prev_mode)
                    {
                        this.notify_default_mode_changed(next_mode, cx);
                    }
                    this.flush_persistence();
                    cx.notify();
                }
            });
        })
    }

    fn open_sidebar_on_click(&self, element: Stateful<Div>) -> Stateful<Div> {
        let pane_id = self.target.pane_id;
        let shell = self.shell.clone();
        element.cursor_pointer().on_click(move |_, _, app| {
            let _ = shell.update(app, |this, cx| {
                let split = &mut this.state.split;
                if let Some(index) = split.panes.iter().position(|pane| pane.id == pane_id) {
                    split.active_pane = index;
                }
                this.state.inspector_tab = Some(DocInspectorTab::Info);
                cx.notify();
            });
        })
    }

    fn header(&self, state: Option<PropertiesTableState>) -> AnyElement {
        let toggle = self
            .part("properties_toggle")
            .snapshot_text(Key::DocPageHeaderInfo.t(self.locale))
            .flex()
            .flex_col()
            .w_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(ROW_HEIGHT))
                    .p(px(CELL_PADDING))
                    .mb(px(ROW_GAP))
                    .text_size(px(16.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.text_secondary)
                    .child(Key::DocPageHeaderInfo.t(self.locale))
                    .child(toggle_icon(state.is_some(), self.text_secondary)),
            )
            .child(self.divider());
        let next = match state {
            Some(_) => None,
            None => Some(PropertiesTableState::default()),
        };
        self.set_state_on_click(toggle, next).into_any_element()
    }

    fn section_header(&self, state: PropertiesTableState) -> AnyElement {
        let open = !state.section_collapsed;
        let (text, icon) = if open {
            (self.target.palette.text_primary, self.icon_primary)
        } else {
            (self.text_secondary, self.icon_secondary)
        };
        let header = self
            .part("properties.section")
            .flex()
            .items_center()
            .gap(px(6.0))
            .w_full()
            .h(px(ROW_HEIGHT))
            .p(px(CELL_PADDING))
            .font_weight(FontWeight::MEDIUM)
            .text_color(text)
            .child(Key::DocPageHeaderWorkspaceProperties.t(self.locale))
            .child(toggle_icon(open, icon));
        let next = PropertiesTableState {
            section_collapsed: open,
            ..state
        };
        self.set_state_on_click(header, Some(next))
            .into_any_element()
    }

    fn section(&self, state: PropertiesTableState, rows: &[PropertyRow]) -> Div {
        let hidden = rows.iter().filter(|row| row.hidden).count();
        let show_all = state.show_hidden || hidden == 0;
        let rows_div = div().flex().flex_col().w_full().gap(px(ROW_GAP)).children(
            rows.iter()
                .filter(|row| row.is_visible(state.show_hidden))
                .map(|row| self.row(row)),
        );
        let rows_div = if let Some(reorder) = &self.snapshot.reorder {
            let (target, shell) = (self.target.clone(), self.shell.clone());
            let workspace = self.snapshot.workspace.clone();
            reorder.container(rows_div, move |source, target_id, after, app| {
                let _ = shell.update(app, |this, cx| {
                    if this.state.store.active_workspace().id != workspace
                        || this.is_pane_readonly(target.pane_id, target.tab_id, &target.doc_id)
                        || !this.state.split.panes.iter().any(|pane| {
                            pane.id == target.pane_id
                                && pane.active_tab().id == target.tab_id
                                && pane.active_route().doc_id() == Some(target.doc_id.as_str())
                        })
                    {
                        return;
                    }
                    this.sync_editors(cx);
                    if this.state.store.reorder_workspace_property(
                        &target.doc_id,
                        source,
                        target_id,
                        after,
                    ) {
                        this.flush_persistence();
                        cx.notify();
                    }
                });
            })
        } else {
            rows_div
        };
        let mut section = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(ROW_GAP))
            .child(rows_div);
        if show_all {
            section = section.child(self.actions());
        }
        if hidden > 0 {
            let (label, icon) = if show_all {
                (
                    affine_i18n::doc_page_header_hide_properties(self.locale, hidden as u64),
                    icons::ARROW_UP_SMALL,
                )
            } else {
                (
                    affine_i18n::doc_page_header_more_properties(self.locale, hidden as u64),
                    icons::ARROW_DOWN_SMALL,
                )
            };
            let button = self.action_button("properties.more", label, icon);
            let next = PropertiesTableState {
                show_hidden: !state.show_hidden,
                ..state
            };
            section = section.child(
                div()
                    .flex()
                    .child(self.set_state_on_click(button, Some(next))),
            );
        }
        section
    }

    fn action_button(
        &self,
        part: &'static str,
        label: impl Into<SharedString>,
        icon: icons::IconDef,
    ) -> Stateful<Div> {
        let hover = self.target.palette.hover_overlay;
        self.action_button_style(self.part(part), label, icon)
            .hover(move |style| style.bg(hover))
    }

    /// The content and box of an action button. The caller gives it its hover background.
    fn action_button_style(
        &self,
        button: Stateful<Div>,
        label: impl Into<SharedString>,
        icon: icons::IconDef,
    ) -> Stateful<Div> {
        let label = label.into();
        button
            .snapshot_text(label.clone())
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .gap(px(6.0))
            .h(px(ROW_HEIGHT))
            .pl(px(CELL_PADDING))
            .pr(px(8.0))
            .rounded(px(4.0))
            .text_color(self.text_tertiary)
            .child(row_icon(icon, self.icon_secondary))
            .child(label)
    }

    /// `Add property` opens the menu of the property types, and `Config properties` opens the
    /// properties sidebar, which arranges the properties.
    fn actions(&self) -> Div {
        const GROUP: &str = "page-header-property-actions";
        let mut actions = div().group(GROUP).flex().w_full().pt(px(2.0));
        if !self.target.readonly {
            let trigger = self.target.picker_trigger(
                self.target.element_id("properties.add"),
                self.target.snapshot("properties.add"),
                PageHeaderOverlayKind::CreateProperty,
                self.shell,
            );
            let add = self
                .action_button_style(
                    trigger,
                    Key::DocPageHeaderAddProperty.t(self.locale),
                    icons::PLUS,
                )
                .w(px(NAME_WIDTH));
            actions = actions.child(add);
        }
        let config = self
            .action_button(
                "properties.config",
                Key::DocPageHeaderConfigProperties.t(self.locale),
                icons::PROPERTY,
            )
            .w(px(NAME_WIDTH))
            .opacity(0.0)
            .group_hover(GROUP, |style| style.opacity(1.0));
        actions.child(self.open_sidebar_on_click(config))
    }
}
