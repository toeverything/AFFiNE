mod comments;
#[cfg(test)]
mod comments_regressions;
#[cfg(test)]
mod comments_tests;
mod frame_panel;
mod frame_preview;
mod frame_settings;
mod frame_title_input;
#[cfg(test)]
mod nondoc_parity_tests;
mod outline;
mod outline_notes;
mod properties;
mod reorder;
#[cfg(test)]
mod tests;

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use frame_title_input::FrameTitleInput;
pub(crate) use properties::{
    PageHeaderBacklinks, PageHeaderMenuScroll, PropertyValueField, render_doc_info_body,
    render_page_header_database_backlinks, render_page_header_date_value,
    render_page_header_journal_calendar, render_page_header_property_editor,
};
use reorder::{ReorderList, frame_order_updates, write_frame_order};

use ui::{
    Anchor, AnyView, App, AppContext as _, Bounds, Context, Div, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, Pixels, RenderOnce, Stateful,
    StatefulInteractiveElement, Styled, Window, anchored, canvas, div, point, px, svg,
};
use ui_tokens::{
    FONT_SANS, ThemeMode,
    icons::{FRAME, PROPERTY, SIDEBAR, TOC},
};

pub(super) use super::{
    button, created_at, display_time, max_width, resolve_tag_color, update_tag, vertical_scroll,
};
use crate::{
    DesktopFlexExt, DesktopPalette, DesktopRoute, JOURNAL_ICON_SVG, SidebarTabPlacement,
    peek_view::{TOOLTIP_GAP, tooltip_bubble},
    workbench::{DesktopShellView, DocInspectorTab},
};

pub const WORKBENCH_SIDEBAR_WIDTH: f32 = 320.0;

#[derive(Clone, Copy)]
struct SwitcherStyle {
    mode: ThemeMode,
    track_bg: Hsla,
    active_bg: Hsla,
    hover_bg: Hsla,
    active_icon: Hsla,
    inactive_icon: Hsla,
}

impl SwitcherStyle {
    fn from_palette(palette: DesktopPalette) -> Self {
        let mode = if palette.bg_canvas.l < 0.5 {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        let tokens = crate::theme_tokens_for(mode);
        Self {
            mode,
            track_bg: crate::theme_color(
                tokens,
                "--affine-v2-switch-switchBackground-background",
                tokens.background_secondary,
            ),
            active_bg: crate::theme_color(
                tokens,
                "--affine-v2-switch-buttonBackground-active",
                tokens.background_primary,
            ),
            hover_bg: crate::theme_color(
                tokens,
                "--affine-v2-switch-buttonBackground-hover",
                tokens.hover,
            ),
            active_icon: crate::theme_color(
                tokens,
                "--affine-v2-switch-iconColor-active",
                tokens.text_secondary,
            ),
            inactive_icon: crate::theme_color(
                tokens,
                "--affine-v2-switch-iconColor-default",
                tokens.text_secondary,
            ),
        }
    }
}

pub(super) fn available_tabs(route: &DesktopRoute) -> &'static [DocInspectorTab] {
    match route {
        DesktopRoute::Doc(_) => &[
            DocInspectorTab::Info,
            DocInspectorTab::Journal,
            DocInspectorTab::Outline,
            DocInspectorTab::Frame,
        ],
        DesktopRoute::AllDocs
        | DesktopRoute::Journals
        | DesktopRoute::Collection(_)
        | DesktopRoute::Tag(_) => &[DocInspectorTab::Journal],
        DesktopRoute::Trash | DesktopRoute::Contributed(_) => &[],
    }
}

pub(super) fn effective_tab(
    route: &DesktopRoute,
    remembered: DocInspectorTab,
) -> Option<DocInspectorTab> {
    let tabs = available_tabs(route);
    if tabs.contains(&remembered) {
        Some(remembered)
    } else {
        tabs.first().copied()
    }
}

fn tab_meta(
    tab: DocInspectorTab,
    shell: &Entity<DesktopShellView>,
    app: &App,
) -> (&'static str, &'static str, &'static [u8]) {
    let locale = shell.read(app).state.locale();
    match tab {
        DocInspectorTab::Info => (
            "desktop.inspector.tab.info",
            Key::DesktopMenuProperties.t(locale),
            PROPERTY.svg.as_bytes(),
        ),
        DocInspectorTab::Journal => (
            "desktop.inspector.tab.journal",
            Key::ShellLabelsJournal.t(locale),
            JOURNAL_ICON_SVG,
        ),
        DocInspectorTab::Outline => (
            "desktop.inspector.tab.outline",
            Key::DesktopMenuInspectorOutline.t(locale),
            TOC.svg.as_bytes(),
        ),
        DocInspectorTab::Comments => (
            "desktop.inspector.tab.comments",
            Key::DesktopMenuComments.t(locale),
            ui_tokens::icons::COMMENT.svg.as_bytes(),
        ),
        DocInspectorTab::Frame => (
            "desktop.inspector.tab.frame",
            Key::DesktopMenuFrame.t(locale),
            FRAME.svg.as_bytes(),
        ),
        DocInspectorTab::Contributed(id) => shell
            .read(app)
            .contributions
            .tab(id)
            .map_or((id, id, &[]), |tab| {
                (id, tab.label(locale), tab.icon.svg.as_bytes())
            }),
    }
}

pub(crate) fn render_doc_inspector(
    tab: DocInspectorTab,
    doc_id: Option<&str>,
    shell: &mut DesktopShellView,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement {
    let workspace_id = shell.state.store.active_workspace().id.clone();
    let scope = doc_id.map(|doc| shell.doc_scope(doc));
    let epoch = scope.as_ref().and_then(|scope| shell.scope_epoch(scope));
    let contributed = shell.contributions.sidebar_view(tab, scope, epoch, cx);
    ui::ViewElement::new(RightSidebar {
        tab,
        doc_id: doc_id.map(ToOwned::to_owned),
        workspace_id,
        palette,
        shell: cx.entity(),
        contributed,
    })
}

struct RightSidebar {
    tab: DocInspectorTab,
    doc_id: Option<String>,
    workspace_id: String,
    palette: DesktopPalette,
    shell: Entity<DesktopShellView>,
    contributed: Option<AnyView>,
}

impl RenderOnce for RightSidebar {
    fn render(self, _: &mut Window, app: &mut App) -> impl IntoElement {
        let route = self
            .shell
            .read(app)
            .state
            .split
            .active()
            .active_route()
            .clone();
        let doc_id = self.doc_id.as_deref().or_else(|| route.doc_id());
        let mut tabs = available_tabs(&route).to_vec();
        if let Some(doc) = doc_id {
            let shell = self.shell.read(app);
            if shell.comments_available(doc) {
                tabs.push(DocInspectorTab::Comments);
            }
            let scope = shell.doc_scope(doc);
            let contributed = |placement| {
                (shell.contributions.shown_tabs(&scope, placement, app))
                    .map(|tab| DocInspectorTab::Contributed(tab.id))
                    .collect::<Vec<_>>()
            };
            tabs.splice(0..0, contributed(SidebarTabPlacement::BeforeBuiltIn));
            tabs.extend(contributed(SidebarTabPlacement::AfterBuiltIn));
        }
        let effective = tabs
            .contains(&self.tab)
            .then_some(self.tab)
            .or_else(|| effective_tab(&route, self.tab));
        let key = format!(
            "desktop.inspector.scroll.{}.{doc_id:?}.{effective:?}",
            self.workspace_id
        );
        let content = match (effective, doc_id) {
            (Some(DocInspectorTab::Info), Some(id)) => {
                ui::ViewElement::new(properties::Properties::new(
                    self.shell.clone(),
                    id.to_owned(),
                    self.workspace_id.clone(),
                    key.into(),
                    properties::PropertiesLocation::Inspector,
                    true,
                    self.palette,
                ))
                .into_any_element()
            }
            (Some(DocInspectorTab::Outline), Some(id)) => {
                ui::ViewElement::new(outline::OutlinePanel {
                    shell: self.shell.clone(),
                    doc: id.to_owned(),
                    workspace: self.workspace_id.clone(),
                    scroll_key: key.into(),
                    palette: self.palette,
                })
                .into_any_element()
            }
            (Some(DocInspectorTab::Frame), Some(id)) => {
                ui::ViewElement::new(frame_panel::FramePanel {
                    shell: self.shell.clone(),
                    doc: id.to_owned(),
                    workspace: self.workspace_id.clone(),
                    scroll_key: key.into(),
                    palette: self.palette,
                })
                .into_any_element()
            }
            (Some(DocInspectorTab::Comments), Some(id)) => {
                ui::ViewElement::new(comments::CommentsPanel {
                    shell: self.shell.clone(),
                    doc: id.to_owned(),
                    palette: self.palette,
                })
                .into_any_element()
            }
            (Some(DocInspectorTab::Contributed(_)), Some(_)) => div()
                .flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .children(self.contributed)
                .into_any_element(),
            (Some(DocInspectorTab::Journal), _) => {
                super::journals::journal_month_picker(key.into(), self.palette, self.shell.clone())
                    .into_any_element()
            }
            _ => div()
                .snapshot("desktop.inspector.empty", Some("desktop.inspector"))
                .flex()
                .flex_1()
                .w_full()
                .h_full()
                .items_center()
                .justify_center()
                .text_size(px(14.0))
                .text_color(self.palette.text_secondary)
                .child("No Selection")
                .into_any_element(),
        };
        let switcher = SwitcherStyle::from_palette(self.palette);
        let mut header = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(12.0))
            .h(px(52.0))
            .flex_shrink(0.0)
            .border_b_1()
            .border_color(self.palette.border);
        if !tabs.is_empty() {
            let mut track = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .p(px(4.0))
                .rounded(px(8.0))
                .bg(switcher.track_bg);
            for target in tabs {
                let meta = tab_meta(target, &self.shell, app);
                track = track.child(inspector_tab_btn(
                    target,
                    meta,
                    effective,
                    switcher,
                    self.shell.clone(),
                ));
            }
            header = header.child(track);
        }
        let close_shell = self.shell.clone();
        header = header.child(div().flex_1()).child(
            button("desktop.inspector.close", "", self.palette, true)
                .snapshot(
                    ui::snap_id!("desktop.inspector.close"),
                    Some("desktop.inspector"),
                )
                .size(px(28.0))
                .px(px(0.0))
                .child(
                    svg()
                        .data(SIDEBAR.svg.as_bytes())
                        .size(px(20.0))
                        .text_color(self.palette.accent),
                )
                .on_click(move |_, _, app| {
                    close_shell.update(app, |this, cx| {
                        this.state.inspector_tab = None;
                        cx.notify();
                    });
                }),
        );
        max_width(div().id("desktop.inspector"), ui::relative(1.0))
            .snapshot("desktop.inspector", Some("desktop.shell.root"))
            .w(px(WORKBENCH_SIDEBAR_WIDTH))
            .h_full()
            .flex_shrink(0.0)
            .bg(self.palette.bg_canvas)
            .border_l_1()
            .border_color(self.palette.border)
            .font_family(FONT_SANS)
            .flex()
            .flex_col()
            .child(header)
            .child(content)
    }
}

fn inspector_tab_btn(
    target: DocInspectorTab,
    (id, label, icon): (&'static str, &'static str, &'static [u8]),
    current: Option<DocInspectorTab>,
    style: SwitcherStyle,
    shell: Entity<DesktopShellView>,
) -> Stateful<Div> {
    let active = current == Some(target);
    let anchor = Rc::new(Cell::new(Bounds::default()));
    let anchor_capture = anchor.clone();
    let mut btn = div()
        .id(id)
        .snapshot(id, Some("desktop.inspector"))
        .relative()
        .tab_stop(true)
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.0))
        .rounded(px(6.0))
        .cursor_pointer();
    if active {
        btn = btn
            .bg(style.active_bg)
            .shadow(crate::theme_shadow(style.mode, "--affine-button-shadow"));
    } else {
        let hover_bg = style.hover_bg;
        btn = btn
            .bg(ui::transparent_black())
            .hover(move |s| s.bg(hover_bg));
    }
    btn = btn.child(
        canvas(
            move |bounds, _, _| anchor_capture.set(bounds),
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0(),
    );
    btn.interactivity().tooltip(move |_, app| {
        app.new(|_| TabTooltip {
            label,
            theme: style.mode,
            anchor: anchor.clone(),
        })
        .into()
    });
    btn.child(svg().data(icon).size(px(20.0)).text_color(if active {
        style.active_icon
    } else {
        style.inactive_icon
    }))
    .on_click(move |_, _, app| {
        if !active {
            shell.update(app, |this, cx| {
                this.state.inspector_tab = Some(target);
                cx.notify();
            });
        }
    })
}

struct TabTooltip {
    label: &'static str,
    theme: ThemeMode,
    anchor: Rc<Cell<Bounds<Pixels>>>,
}

impl ui::Render for TabTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        anchored()
            .anchor(Anchor::TopCenter)
            .attach(self.anchor.get(), Anchor::BottomCenter)
            .offset(point(px(0.0), px(TOOLTIP_GAP)))
            .child(
                tooltip_bubble(self.label, self.theme)
                    .shadow(crate::theme_shadow(self.theme, "--affine-shadow-1"))
                    .snapshot("desktop.inspector.tab.tooltip", Some("desktop.shell.root"))
                    .snapshot_text(self.label),
            )
    }
}

pub(super) fn section_title(label: &'static str, palette: DesktopPalette) -> Div {
    div()
        .text_size(px(14.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_primary)
        .child(label)
}
