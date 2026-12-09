use std::rc::Rc;

use ui::{
    App, Div, ElementId, Entity, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, px, svg,
};
use ui_kit::{VirtualList, VirtualWindow};
use ui_tokens::icons;

use super::{Properties, PropertiesLocation, PropertiesScrollState, PropertyFocusStop};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, EDGELESS_ICON_SVG, JOURNAL_ICON_SVG, doc_store::DesktopDocMeta,
};
use affine_store::directory::DocMode;

const LINK_ROW_HEIGHT: f32 = 28.0;
const LINK_ROW_GAP: f32 = 2.0;
const LINK_ROW_STRIDE: f32 = LINK_ROW_HEIGHT + LINK_ROW_GAP;
const BACKLINKS_OVERSCAN: f32 = 60.0;

pub(super) fn backlinks_height(count: usize) -> f32 {
    if count == 0 {
        0.0
    } else {
        count as f32 * LINK_ROW_STRIDE - LINK_ROW_GAP
    }
}

fn backlinks_window(
    count: usize,
    scroll_y: f32,
    viewport_height: f32,
    backlinks_top: f32,
) -> VirtualWindow {
    let vis_top = (scroll_y - backlinks_top).max(0.0);
    let vis_bottom = (scroll_y + viewport_height - backlinks_top).max(0.0);
    let vis_height = (vis_bottom - vis_top).max(0.0);
    VirtualList::fixed(count, LINK_ROW_STRIDE).window(vis_height, vis_top, BACKLINKS_OVERSCAN)
}

#[derive(Clone, Copy)]
enum LinkDirection {
    Outgoing,
    Backlinks,
}

impl LinkDirection {
    fn label(self, t: &crate::i18n::PageHeaderStrings) -> &'static str {
        match self {
            Self::Outgoing => t.outgoing_links,
            Self::Backlinks => t.backlinks,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Outgoing => "outgoing",
            Self::Backlinks => "backlink",
        }
    }
}

pub(super) struct LinkSection {
    pub(super) collapsed: bool,
    pub(super) focus: PropertyFocusStop,
}

impl LinkSection {
    pub(super) fn new(app: &App) -> Self {
        Self {
            collapsed: false,
            focus: PropertyFocusStop::new(app),
        }
    }
}

impl Properties {
    fn link_row(
        &self,
        direction: LinkDirection,
        doc: &DesktopDocMeta,
        app: &App,
    ) -> ui::Stateful<Div> {
        let palette = self.palette;
        let shell = self.shell.clone();
        let workspace = self.workspace.clone();
        let id = doc.id.clone();
        let label: SharedString = if doc.title.trim().is_empty() {
            SharedString::new_static(
                crate::i18n::page_header(&shell.read(app).state.display_language).untitled,
            )
        } else {
            doc.title.clone().into()
        };
        let icon_svg = link_doc_icon(doc);
        let in_dialog = matches!(self.location, PropertiesLocation::PageInformation(_));
        let row = div()
            .id(ElementId::NamedInteger(
                SharedString::new_static("inspector-link"),
                ui::hash(&(direction.key(), id.as_str())),
            ))
            .flex()
            .items_center()
            .gap(px(6.0))
            .min_h(px(LINK_ROW_HEIGHT))
            .px(px(6.0))
            .rounded(px(6.0))
            .text_size(px(13.0))
            .text_color(palette.text_primary)
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_overlay))
            .child(
                svg()
                    .data(icon_svg)
                    .size(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_muted),
            )
            .child(div().min_w_0().truncate().child(label.clone()))
            .on_click(move |event, window, app| {
                let modifiers = event.modifiers();
                shell.update(app, |shell, cx| {
                    if shell.state.store.active_workspace().id != workspace {
                        return;
                    }
                    shell.navigate_from_doc_info(
                        in_dialog,
                        modifiers.shift,
                        window,
                        cx,
                        |shell, _| {
                            if modifiers.shift {
                                shell.state.open_peek_view_with_mode(&id, None);
                            } else if modifiers.platform || modifiers.control {
                                shell.state.open_header_doc_in_new_tab(&id);
                            } else {
                                shell.state.open_doc_in_active_pane(&id);
                            }
                        },
                    );
                });
            });
        let prefix = match (&self.location, direction) {
            (PropertiesLocation::Inspector, LinkDirection::Backlinks) => {
                "desktop.inspector.backlink."
            }
            (PropertiesLocation::Inspector, LinkDirection::Outgoing) => {
                "desktop.inspector.outgoing."
            }
            (PropertiesLocation::PageInformation(_), LinkDirection::Backlinks) => {
                "desktop.header.info.backlink."
            }
            (PropertiesLocation::PageInformation(_), LinkDirection::Outgoing) => {
                "desktop.header.info.outgoing."
            }
        };
        let id = &doc.id;
        row.snapshot(
            ui::snap_id!("{prefix}{id}"),
            Some(self.location.parent_snapshot()),
        )
        .snapshot_text(label)
    }

    pub(super) fn outgoing_section(
        &self,
        docs: Vec<&DesktopDocMeta>,
        scroll: &Entity<PropertiesScrollState>,
        window: &Window,
        app: &App,
    ) -> Option<Div> {
        if docs.is_empty() {
            return None;
        }
        let direction = LinkDirection::Outgoing;
        let collapsed = scroll.read(app).outgoing.collapsed;
        let mut section =
            self.link_section_header(direction, docs.len(), collapsed, scroll, window, app);
        if !collapsed {
            section = section.children(
                docs.into_iter()
                    .map(|doc| self.link_row(direction, doc, app)),
            );
        }
        Some(section)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn backlinks_section(
        &self,
        backlinks: &[String],
        offset: f32,
        viewport_height: f32,
        backlinks_top: f32,
        scroll: &Entity<PropertiesScrollState>,
        window: &Window,
        app: &App,
    ) -> Option<Div> {
        let state = scroll.read(app);
        let count = backlinks.len();
        if count == 0 {
            state.backlinks_top.set(None);
            return None;
        }
        let direction = LinkDirection::Backlinks;
        let collapsed = state.backlinks.collapsed;
        let section = self.link_section_header(direction, count, collapsed, scroll, window, app);
        if collapsed {
            state.backlinks_top.set(None);
            return Some(section);
        }
        let slice = backlinks_window(count, offset, viewport_height, backlinks_top);
        let rendered_range = slice.visible_range.clone();
        let mut items = div().relative().flex().flex_col().w_full();
        if slice.leading_spacer > 0.0 {
            items = items.child(div().h(px(slice.leading_spacer)).flex_shrink(0.0));
        }
        let store = &self.shell.read(app).state.store;
        for (idx_in_slice, id) in backlinks[slice.visible_range.clone()].iter().enumerate() {
            let index = slice.visible_range.start + idx_in_slice;
            let Some(entry) = store.get_doc(id) else {
                continue;
            };
            let mut row = self.link_row(direction, &entry.meta, app);
            if index + 1 < count {
                row = row.mb(px(LINK_ROW_GAP));
            }
            items = items.child(row);
        }
        let trailing_spacer = if slice.visible_range.end < count {
            ((count - slice.visible_range.end) as f32 * LINK_ROW_STRIDE - LINK_ROW_GAP).max(0.0)
        } else {
            0.0
        };
        if trailing_spacer > 0.0 {
            items = items.child(div().h(px(trailing_spacer)).flex_shrink(0.0));
        }

        let scroll_for_top = scroll.clone();
        let viewport_cell = Rc::clone(&state.viewport_height);
        let backlinks_top_cell = Rc::clone(&state.backlinks_top);
        let measure_top = canvas(
            move |bounds, window, app| {
                let mask = window.content_mask().bounds;
                let actual_top = f32::from(bounds.origin.y) - f32::from(mask.origin.y) + offset;
                let actual_viewport = f32::from(mask.size.height);
                backlinks_top_cell.set(Some(actual_top));
                viewport_cell.set(Some(actual_viewport));
                let new_range =
                    backlinks_window(count, offset, actual_viewport, actual_top).visible_range;
                if new_range != rendered_range {
                    window.defer(app, move |_, app| {
                        scroll_for_top.update(app, |_, cx| cx.notify());
                    });
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0();
        Some(section.child(items.child(measure_top)))
    }

    fn link_section_header(
        &self,
        direction: LinkDirection,
        count: usize,
        collapsed: bool,
        scroll: &Entity<PropertiesScrollState>,
        window: &Window,
        app: &App,
    ) -> Div {
        let palette = self.palette;
        let prefix = self.location.snapshot_prefix();
        let key = direction.key();
        let copy = crate::i18n::page_header(&self.shell.read(app).state.display_language);
        let label = format!("{} · {count}", direction.label(copy));
        let state = scroll.read(app);
        let focus = match direction {
            LinkDirection::Outgoing => &state.outgoing.focus,
            LinkDirection::Backlinks => &state.backlinks.focus,
        };
        let toggle = {
            let scroll = scroll.clone();
            move |app: &mut App| {
                scroll.update(app, |state, cx| {
                    let section = match direction {
                        LinkDirection::Outgoing => &mut state.outgoing,
                        LinkDirection::Backlinks => &mut state.backlinks,
                    };
                    section.collapsed = !section.collapsed;
                    cx.notify();
                });
            }
        };
        let click = toggle.clone();
        let icon = if collapsed {
            icons::TOGGLE_RIGHT
        } else {
            icons::TOGGLE_DOWN
        };
        let header = div()
            .id(&focus.handle)
            .snapshot(
                ui::snap_id!("{prefix}.links.{key}"),
                Some(self.location.parent_snapshot()),
            )
            .snapshot_text(label.clone())
            .snapshot_focused(focus.handle.is_focused(window))
            .track_focus(&focus.handle)
            .tab_stop(true)
            .relative()
            .flex()
            .items_center()
            .gap(px(6.0))
            .min_h(px(28.0))
            .px(px(6.0))
            .rounded(px(6.0))
            .border(px(PropertyFocusStop::BORDER_WIDTH))
            .border_color(ui::transparent_black())
            .text_size(px(13.0))
            .text_color(palette.text_primary)
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_overlay))
            .focus_visible(move |style| style.border_color(palette.text_primary))
            .child(div().min_w_0().truncate().child(label))
            .child(
                svg()
                    .data(icon.svg.as_bytes())
                    .size(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_muted),
            )
            .child(focus.measure())
            .on_click(move |_, _, app| click(app))
            .on_key_down(move |event, window, app| {
                let key = &event.keystroke;
                if matches!(key.key.as_str(), "enter" | "space" | " ") && !key.modifiers.modified()
                {
                    toggle(app);
                } else {
                    return;
                }
                window.prevent_default();
                app.stop_propagation();
            });
        div()
            .flex()
            .flex_col()
            .gap(px(LINK_ROW_GAP))
            .pt(px(12.0))
            .border_t_1()
            .border_color(palette.border)
            .child(header)
    }
}

fn link_doc_icon(doc: &DesktopDocMeta) -> &'static [u8] {
    if doc.journal_date.is_some() {
        JOURNAL_ICON_SVG
    } else if doc.default_mode == DocMode::Edgeless {
        EDGELESS_ICON_SVG
    } else {
        DOC_ICON_SVG
    }
}

#[cfg(test)]
mod tests {
    use super::link_doc_icon;
    use crate::{DOC_ICON_SVG, EDGELESS_ICON_SVG, JOURNAL_ICON_SVG, doc_store::DesktopDocMeta};
    use affine_store::directory::DocMode;

    #[test]
    fn link_doc_icon_prefers_journal_then_edgeless_then_page() {
        let mut meta = DesktopDocMeta {
            id: "d".into(),
            title: String::new(),
            summary: String::new(),
            default_mode: DocMode::Page,
            page_width: None,
            tags: Vec::new(),
            is_favorite: false,
            trashed: false,
            journal_date: None,
            updated_at_ms: 0,
            outgoing_refs: Vec::new(),
        };
        assert_eq!(link_doc_icon(&meta), DOC_ICON_SVG);
        meta.default_mode = DocMode::Edgeless;
        assert_eq!(link_doc_icon(&meta), EDGELESS_ICON_SVG);
        meta.journal_date = Some("2026-12-05".into());
        assert_eq!(link_doc_icon(&meta), JOURNAL_ICON_SVG);
    }
}
