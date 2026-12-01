//! Document header of a Page-mode pane in the order of the JS `0.27.5` editor: the document icon,
//! the editable document title or its journal date, and the workspace properties table.
//!
//! The icon and the table are host slots of the editor page column, so they scroll with the page
//! and use its content width. The `Use this template` banner stays above the editor.

mod create_property_menu;
pub(crate) mod doc_icon;
mod icon_picker;
mod journal;
pub(crate) mod journal_title;
mod properties_table;
pub(crate) mod property_cells;
mod property_reorder;
mod property_rows;
mod shell_ops;
#[cfg(test)]
mod table_edit_tests;
mod tag_picker;

use affine_i18n::Key;
pub(crate) use property_cells::set_doc_journal_date;
pub(crate) use property_reorder::PropertyReorderList;
pub(crate) use property_rows::doc_date_label;
pub(in crate::workbench) use shell_ops::render_topbar_lock_control;

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

use playground::PageSlot;
use ui::{
    AnyElement, Context, ElementId, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, SnapshotId, StatefulInteractiveElement, Styled, WeakEntity,
    canvas, div, prelude::FluentBuilder as _, px,
};

use super::DesktopShellView;
use crate::{
    DesktopFlexExt, DesktopPalette, doc_store::DatabaseBacklinks, split_view::PaneId, theme_color,
    theme_tokens_for,
};

pub(crate) const TEMPLATE_BANNER_HEIGHT: f32 = 40.0;

/// Open properties tables by workspace, pane, tab, and document. A closed table has no entry.
pub(in crate::workbench) type OpenPropertiesTables =
    BTreeMap<(String, PaneId, u64, String), PropertiesTableEntry>;

#[derive(Clone, Copy, Default)]
pub(in crate::workbench) struct PropertiesTableState {
    section_collapsed: bool,
    show_hidden: bool,
}

#[derive(Default)]
pub(in crate::workbench) struct PropertiesTableEntry {
    state: PropertiesTableState,
    cached: Option<properties_table::CachedPropertyRows>,
    database_backlinks: Rc<RefCell<DatabaseBacklinks>>,
    reorder: Option<PropertyReorderList>,
}

/// One host `PageSlot` paired with its `(expected_height.ceil().to_bits(), content_key)`
/// fingerprint so steady shell frames can skip redundant `set_page_slots` / `cx.notify()` calls.
pub(crate) struct KeyedPageSlot {
    pub(crate) slot: PageSlot,
    pub(crate) key: (u32, u64),
}

impl KeyedPageSlot {
    pub(crate) fn new(
        expected_height: f32,
        content: u64,
        render: impl Fn(&mut ui::Window, &mut ui::App) -> AnyElement + 'static,
    ) -> Self {
        Self {
            slot: PageSlot::new(expected_height, content, render),
            key: (expected_height.ceil().to_bits(), content),
        }
    }
}

/// Fingerprint of the host slots on a mounted Page editor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PageSlotsFingerprint {
    pub(crate) above_title: Option<(u32, u64)>,
    pub(crate) title: Option<(u32, u64)>,
    pub(crate) below_title: Option<(u32, u64)>,
    pub(crate) page_footer: Option<(u32, u64)>,
}

/// Elements that one pane adds to its editor.
#[derive(Default)]
pub(crate) struct PanePageHeader {
    pub(crate) readonly: bool,
    pub(crate) template_banner: Option<AnyElement>,
    pub(crate) above_title: Option<KeyedPageSlot>,
    pub(crate) title: Option<KeyedPageSlot>,
    pub(crate) below_title: Option<KeyedPageSlot>,
    pub(crate) page_footer: Option<KeyedPageSlot>,
}

/// The pane and document that a header element belongs to.
#[derive(Clone)]
struct HeaderTarget {
    pane_idx: usize,
    pane_id: PaneId,
    tab_id: u64,
    doc_id: String,
    readonly: bool,
    palette: DesktopPalette,
}

impl HeaderTarget {
    #[inline]
    fn element_id(&self, part: &'static str) -> ElementId {
        (part, self.pane_idx).into()
    }

    #[inline]
    fn keyed_element_id(&self, part: &'static str, key: impl Into<SharedString>) -> ElementId {
        (self.element_id(part), key.into()).into()
    }

    #[inline]
    fn snapshot(&self, part: &str) -> SnapshotId {
        if self.pane_idx == 0 {
            ui::snap_id!("desktop.page_header.{part}")
        } else {
            ui::snap_id!("desktop.pane.{}.page_header.{part}", self.pane_idx)
        }
    }

    #[inline]
    fn snapshot_prop(&self, id: &str) -> SnapshotId {
        if self.pane_idx == 0 {
            ui::snap_id!("desktop.page_header.prop.{id}")
        } else {
            ui::snap_id!("desktop.pane.{}.page_header.prop.{id}", self.pane_idx)
        }
    }

    #[inline]
    fn snapshot_prop_value(&self, id: &str) -> SnapshotId {
        self.snapshot_prop_part(id, "value")
    }

    #[inline]
    fn snapshot_prop_part(&self, id: &str, part: &str) -> SnapshotId {
        if self.pane_idx == 0 {
            ui::snap_id!("desktop.page_header.prop.{id}.{part}")
        } else {
            ui::snap_id!(
                "desktop.pane.{}.page_header.prop.{id}.{part}",
                self.pane_idx
            )
        }
    }

    #[inline]
    fn snapshot_tag(&self, tag: &str) -> SnapshotId {
        if self.pane_idx == 0 {
            ui::snap_id!("desktop.page_header.tag.{tag}")
        } else {
            ui::snap_id!("desktop.pane.{}.page_header.tag.{tag}", self.pane_idx)
        }
    }

    #[inline]
    fn snapshot_tag_remove(&self, tag: &str) -> SnapshotId {
        if self.pane_idx == 0 {
            ui::snap_id!("desktop.page_header.tag.remove.{tag}")
        } else {
            ui::snap_id!(
                "desktop.pane.{}.page_header.tag.remove.{tag}",
                self.pane_idx
            )
        }
    }

    /// A slot that `render` builds from pre-snapshotted owned data and a weak shell handle for
    /// click handlers, with zero `DesktopShellView` reads or updates during editor render.
    fn slot(
        &self,
        height: f32,
        content: u64,
        cx: &Context<DesktopShellView>,
        render: impl Fn(&HeaderTarget, &WeakEntity<DesktopShellView>) -> AnyElement + 'static,
    ) -> KeyedPageSlot {
        let shell = cx.weak_entity();
        let target = self.clone();
        KeyedPageSlot::new(height, content, move |_, _| render(&target, &shell))
    }

    /// An element that opens a picker 4 px below its bottom left corner.
    fn picker_trigger(
        &self,
        id: ElementId,
        snapshot: SnapshotId,
        kind: PageHeaderOverlayKind,
        shell: &WeakEntity<DesktopShellView>,
    ) -> ui::Stateful<ui::Div> {
        let anchor = Rc::new(Cell::new((0.0, 0.0)));
        let probe = anchor.clone();
        let target = self.clone();
        let hover = self.palette.hover_overlay;
        let shell = shell.clone();
        div()
            .id(id)
            .snapshot(snapshot, Some("desktop.workbench"))
            .relative()
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child(
                canvas(
                    move |bounds, _, _| {
                        probe.set((bounds.left().into(), f32::from(bounds.bottom()) + 4.0));
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .on_click(move |_, window, app| {
                let _ = shell.update(app, |this, cx| {
                    let is_icon = matches!(kind, PageHeaderOverlayKind::Icon);
                    let overlay = PageHeaderOverlay::new(
                        kind.clone(),
                        this.state.store.active_workspace().id.clone(),
                        target.pane_id,
                        target.tab_id,
                        target.doc_id.clone(),
                        anchor.get(),
                        this.new_page_header_search(cx),
                    );
                    if is_icon && overlay.is_current(this) {
                        icon_picker::prepare(this, &overlay, cx);
                    }
                    this.open_page_header_overlay(overlay, window, cx);
                });
            })
    }
}

pub(crate) fn emoji_font() -> ui::Font {
    let mut font = ui::font(ui_tokens::FONT_SANS);
    font.fallbacks = Some(blocksuite_editor::default_font_fallbacks());
    font
}

/// A popover opened from the page header.
pub(crate) struct PageHeaderOverlay {
    pub(crate) workspace_id: String,
    pub(crate) pane_id: PaneId,
    pub(crate) tab_id: u64,
    pub(crate) doc_id: String,
    pub(crate) anchor_x: f32,
    pub(crate) anchor_y: f32,
    kind: PageHeaderOverlayKind,
    search: Entity<icon_picker::PickerSearch>,
}

#[derive(Clone)]
enum PageHeaderOverlayKind {
    Icon,
    Tag,
    CreateProperty,
    EditProperty(SharedString),
    JournalDate(journal::JournalPickerTarget),
}

impl PageHeaderOverlay {
    /// The controls of a popover live for one opening.
    pub(crate) fn instance_id(&self) -> ui::EntityId {
        self.search.entity_id()
    }

    fn new(
        kind: PageHeaderOverlayKind,
        workspace_id: String,
        pane_id: PaneId,
        tab_id: u64,
        doc_id: String,
        (anchor_x, anchor_y): (f32, f32),
        search: Entity<icon_picker::PickerSearch>,
    ) -> Self {
        Self {
            workspace_id,
            pane_id,
            tab_id,
            doc_id,
            anchor_x,
            anchor_y,
            kind,
            search,
        }
    }

    pub(crate) fn is_current(&self, shell: &DesktopShellView) -> bool {
        if let PageHeaderOverlayKind::JournalDate(target) = &self.kind
            && !target.is_current(self, shell)
        {
            return false;
        }
        shell.state.store.active_workspace().id == self.workspace_id
            && shell.state.is_openable_doc(&self.doc_id)
            && !shell.is_pane_readonly(self.pane_id, self.tab_id, &self.doc_id)
            && shell.state.split.panes.iter().any(|pane| {
                pane.id == self.pane_id
                    && pane.active_tab().id == self.tab_id
                    && pane.active_route().doc_id() == Some(self.doc_id.as_str())
            })
    }
}

/// `Use this template` strip above the editor of a template document.
fn render_template_banner(
    target: &HeaderTarget,
    shell: &DesktopShellView,
    column: playground::block_flow::PageGeometry,
    cx: &Context<DesktopShellView>,
) -> AnyElement {
    let palette = target.palette;
    let tokens = theme_tokens_for(shell.state.theme);
    let locale = shell.state.locale();
    let can_use = !shell.is_workspace_readonly();
    let template = target.doc_id.clone();
    let use_button = div()
        .id(target.element_id("page_header.use_template"))
        .snapshot(target.snapshot("use_template"), Some("desktop.workbench"))
        .snapshot_text(Key::DocPageHeaderUseThisTemplate.t(locale))
        .h(px(26.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .bg(palette.accent)
        .text_color(ui::white())
        .when(!can_use, |el| el.opacity(0.45))
        .when(can_use, |el| {
            el.cursor_pointer()
                .hover(move |style| style.bg(palette.accent.opacity(0.88)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.use_template_doc(&template, cx);
                }))
        })
        .child(Key::DocPageHeaderUseThisTemplate.t(locale));
    div()
        .id(target.element_id("page_header.template_banner"))
        .snapshot(
            target.snapshot("template_banner"),
            Some("desktop.workbench"),
        )
        .w_full()
        .h(px(TEMPLATE_BANNER_HEIGHT))
        .flex_shrink(0.0)
        .pl(px(column.column_x))
        .flex()
        .bg(theme_color(
            tokens,
            "--affine-v2-button-templateLabelBackground",
            tokens.background_secondary,
        ))
        .child(
            div()
                .w(px(column.column_width))
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .child(Key::DocPageHeaderTemplateBannerNotice.t(locale)),
                )
                .child(use_button),
        )
        .into_any_element()
}

/// Render the popover of the page header at the shell root.
pub(crate) fn render_page_header_overlay(
    shell: &mut DesktopShellView,
    viewport: (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let overlay = shell.page_header_overlay.as_ref()?;
    if !overlay.is_current(shell) {
        return None;
    }
    match &overlay.kind {
        PageHeaderOverlayKind::Icon => icon_picker::render(shell, overlay, palette, cx),
        PageHeaderOverlayKind::Tag => {
            Some(tag_picker::render(shell, overlay, viewport, palette, cx))
        }
        PageHeaderOverlayKind::CreateProperty => {
            let overlay = shell.page_header_overlay.take()?;
            let menu = create_property_menu::render(shell, &overlay, viewport, palette, cx);
            shell.page_header_overlay = Some(overlay);
            Some(menu)
        }
        PageHeaderOverlayKind::EditProperty(id) => {
            let (rows, _) = shell
                .page_header_property_rows
                .entry(overlay.doc_id.clone())
                .or_default()
                .resolve(&shell.state.store, &overlay.doc_id);
            let info = shell
                .properties_table(overlay.pane_id, overlay.tab_id, &overlay.doc_id)
                .filter(|state| !state.section_collapsed)
                .and_then(|state| {
                    let displayed = property_rows::build_property_rows(
                        &shell.state.store,
                        &rows,
                        &overlay.doc_id,
                        &shell.state.today_date,
                        shell.state.locale(),
                        &|ms| shell.local_zone.offset_minutes(ms),
                    );
                    displayed
                        .iter()
                        .find(|row| row.id == *id && row.is_visible(state.show_hidden))?;
                    rows.iter()
                        .find(|(row, _)| row.id == id.as_ref())
                        .map(|(info, _)| info.clone())
                        .or_else(|| {
                            crate::doc_store::DesktopDocStore::system_property_default_row(
                                id.as_ref(),
                            )
                        })
                });
            Some(create_property_menu::render_editor(
                shell, overlay, info, viewport, palette, cx,
            ))
        }
        PageHeaderOverlayKind::JournalDate(target) => {
            journal::render_calendar(shell, overlay, target, palette, cx)
        }
    }
}
