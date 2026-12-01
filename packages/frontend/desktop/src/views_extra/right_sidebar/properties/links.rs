use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    App, Div, ElementId, Entity, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::{VirtualList, VirtualWindow};

use super::{Properties, PropertiesLocation, PropertiesScrollState, PropertyFocusStop};
use crate::{
    DesktopFlexExt,
    doc_store::DesktopDocMeta,
    workbench::page_header::{doc_icon::DocFallbackIcon, property_cells::toggle_icon},
};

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
pub(super) enum LinkDirection {
    Outgoing,
    Backlinks,
}

impl LinkDirection {
    fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Outgoing => Key::DocPageHeaderOutgoingLinks.t(locale),
            Self::Backlinks => Key::DocPageHeaderBacklinks.t(locale),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Outgoing => "outgoing",
            Self::Backlinks => "backlink",
        }
    }

    fn header_key(self) -> &'static str {
        match self {
            Self::Outgoing => "links.outgoing",
            Self::Backlinks => "links.backlink",
        }
    }
}

/// The `ToggleDownIcon` color of a `PropertyCollapsibleSection` header: `icon/primary` while open,
/// `icon/secondary` while collapsed.
fn toggle_color(theme: ui_tokens::ThemeMode, open: bool) -> ui::Hsla {
    let tokens = crate::theme_tokens_for(theme);
    let name = ["--affine-v2-icon-secondary", "--affine-v2-icon-primary"][usize::from(open)];
    crate::theme_color(tokens, name, tokens.text_secondary)
}

/// The `PropertyCollapsibleSection` of the properties, the backlinks, or the outgoing links.
#[derive(Clone, Copy)]
pub(super) enum Section {
    Properties,
    Links(LinkDirection),
}

impl Section {
    fn key(self) -> &'static str {
        match self {
            Self::Properties => "properties.section",
            Self::Links(direction) => direction.header_key(),
        }
    }

    pub(super) fn state(self, scroll: &PropertiesScrollState) -> &CollapsibleSection {
        match self {
            Self::Properties => &scroll.properties,
            Self::Links(LinkDirection::Outgoing) => &scroll.outgoing,
            Self::Links(LinkDirection::Backlinks) => &scroll.backlinks,
        }
    }

    fn state_mut(self, scroll: &mut PropertiesScrollState) -> &mut CollapsibleSection {
        match self {
            Self::Properties => &mut scroll.properties,
            Self::Links(LinkDirection::Outgoing) => &mut scroll.outgoing,
            Self::Links(LinkDirection::Backlinks) => &mut scroll.backlinks,
        }
    }
}

pub(super) struct CollapsibleSection {
    pub(super) collapsed: bool,
    pub(super) focus: PropertyFocusStop,
}

impl CollapsibleSection {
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
            SharedString::new_static(Key::DocPageHeaderUntitled.t(shell.read(app).state.locale()))
        } else {
            doc.title.clone().into()
        };
        let icon_svg = DocFallbackIcon::from_doc(doc, &shell.read(app).state.today_date).icon_svg();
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
            (PropertiesLocation::PageHeader, LinkDirection::Backlinks) => {
                "desktop.page_header.backlink."
            }
            (PropertiesLocation::PageHeader, LinkDirection::Outgoing) => {
                "desktop.page_header.outgoing."
            }
        };
        let id = &doc.id;
        row.snapshot(
            ui::snap_id!("{prefix}{id}"),
            Some(ui::snap_id!("{}", self.location.parent_snapshot())),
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
        let mut section = self.link_section_header(direction, docs.len(), scroll, window, app);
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
        let section = self.link_section_header(direction, count, scroll, window, app);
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
        scroll: &Entity<PropertiesScrollState>,
        window: &Window,
        app: &App,
    ) -> Div {
        let locale = self.shell.read(app).state.locale();
        let label = format!("{} · {count}", direction.label(locale));
        let header = self.section_header(Section::Links(direction), label, scroll, window, app);
        div()
            .flex()
            .flex_col()
            .gap(px(LINK_ROW_GAP))
            .pt(px(12.0))
            .border_t_1()
            .border_color(self.palette.border)
            .child(header)
    }

    /// The trigger of a `PropertyCollapsibleSection`: its title and a `ToggleDownIcon` that turns
    /// 90 degrees while the section is collapsed. A click, `Enter`, or `Space` toggles it.
    pub(super) fn section_header(
        &self,
        section: Section,
        label: impl Into<SharedString>,
        scroll: &Entity<PropertiesScrollState>,
        window: &Window,
        app: &App,
    ) -> ui::Stateful<Div> {
        let palette = self.palette;
        let prefix = self.location.snapshot_prefix();
        let key = section.key();
        let label = label.into();
        let theme = self.shell.read(app).state.theme;
        let state = section.state(scroll.read(app));
        let open = !state.collapsed;
        let focus = &state.focus;
        let toggle = {
            let scroll = scroll.clone();
            move |app: &mut App| {
                scroll.update(app, |state, cx| {
                    let section = section.state_mut(state);
                    section.collapsed = !section.collapsed;
                    cx.notify();
                });
            }
        };
        let click = toggle.clone();
        let tab_stop = self.accepts_input;
        div()
            .id(&focus.handle)
            .snapshot(
                ui::snap_id!("{prefix}.{key}"),
                Some(ui::snap_id!("{}", self.location.parent_snapshot())),
            )
            .snapshot_text(label.clone())
            .snapshot_focused(focus.handle.is_focused(window))
            .track_focus(&focus.set_tab_stop(tab_stop))
            .tab_stop(tab_stop)
            .relative()
            .flex()
            .items_center()
            .gap(px(6.0))
            .min_h(px(30.0))
            .p(px(4.0))
            .rounded(px(4.0))
            .border(px(PropertyFocusStop::BORDER_WIDTH))
            .border_color(ui::transparent_black())
            .text_size(px(14.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if open {
                palette.text_primary
            } else {
                palette.text_secondary
            })
            .cursor_pointer()
            .focus_visible(move |style| style.border_color(palette.text_primary))
            .child(div().min_w_0().truncate().child(label))
            .child(toggle_icon(open, toggle_color(theme, open)))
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
            })
    }
}
