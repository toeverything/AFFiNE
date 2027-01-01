mod comments;
#[cfg(test)]
mod comments_permissions_tests;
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
mod retained;
#[cfg(test)]
mod splice_tests;
#[cfg(test)]
mod tests;

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use frame_title_input::FrameTitleInput;
pub(crate) use outline::{OutlineHeaderState, OutlineScrollMap};
pub(crate) use properties::{
    PageHeaderBacklinks, PageHeaderMenuScroll, PropertyValueField, render_doc_info_body,
    render_page_header_database_backlinks, render_page_header_date_value,
    render_page_header_journal_calendar, render_page_header_property_editor,
};
use reorder::{ReorderList, frame_order_updates, write_frame_order};
pub(crate) use retained::{
    OutlineProjectionCache, RightSidebarProjection, RightSidebarProjectionKey, RightSidebarView,
    mount_retained_doc_inspector,
};

use ui::{
    Anchor, AnyElement, AnyView, Bounds, Context, Div, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, Stateful, StatefulInteractiveElement, Styled, WeakEntity, anchored,
    canvas, div, point, px, svg,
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

pub(super) fn tab_meta_from_shell(
    tab: DocInspectorTab,
    shell: &DesktopShellView,
    locale: ui_i18n::Locale,
) -> (&'static str, &'static str, &'static [u8]) {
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
        DocInspectorTab::Contributed(id) => {
            shell.contributions.tab(id).map_or((id, id, &[]), |tab| {
                (id, tab.label(locale), tab.icon.svg.as_bytes())
            })
        }
    }
}

pub(crate) fn render_doc_inspector(
    tab: DocInspectorTab,
    doc_id: Option<&str>,
    width: f32,
    direction: ui::Direction,
    shell: &mut DesktopShellView,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    build_right_sidebar_element(tab, doc_id, width, direction, shell, palette, cx)
}

fn build_right_sidebar_shell(
    tabs: &[(DocInspectorTab, (&'static str, &'static str, &'static [u8]))],
    effective: Option<DocInspectorTab>,
    width: f32,
    direction: ui::Direction,
    content: AnyElement,
    palette: DesktopPalette,
    weak_shell: &WeakEntity<DesktopShellView>,
) -> AnyElement {
    let switcher = SwitcherStyle::from_palette(palette);
    let mut header = div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .px(px(12.0))
        .h(px(52.0))
        .flex_shrink(0.0)
        .border_b_1()
        .border_color(palette.border);
    if !tabs.is_empty() {
        let mut track = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .p(px(4.0))
            .rounded(px(8.0))
            .bg(switcher.track_bg);
        for &(target, meta) in tabs {
            track = track.child(inspector_tab_btn(
                target,
                meta,
                effective,
                switcher,
                weak_shell.clone(),
            ));
        }
        header = header.child(track);
    }
    let close_shell = weak_shell.clone();
    header = header.child(div().flex_1()).child(
        button("desktop.inspector.close", "", palette, true)
            .snapshot(
                ui::snap_id!("desktop.inspector.close"),
                Some(ui::snap_id!("desktop.inspector")),
            )
            .size(px(28.0))
            .px(px(0.0))
            .child(
                svg()
                    .data(SIDEBAR.svg.as_bytes())
                    .size(px(20.0))
                    .text_color(palette.accent),
            )
            .on_click(move |_, _, app| {
                if let Some(shell) = close_shell.upgrade() {
                    shell.update(app, |this, cx| {
                        this.state.inspector_tab = None;
                        cx.notify();
                    });
                }
            }),
    );
    max_width(div().id("desktop.inspector"), ui::relative(1.0))
        .snapshot(
            ui::snap_id!("desktop.inspector"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
        .w(px(width))
        .h_full()
        .flex_shrink(0.0)
        .bg(palette.bg_canvas)
        .border_start_1(direction)
        .border_color(palette.border)
        .font_family(FONT_SANS)
        .flex()
        .flex_col()
        .child(header)
        .child(content)
        .into_any_element()
}

fn empty_inspector_content(palette: DesktopPalette) -> AnyElement {
    div()
        .snapshot(
            ui::snap_id!("desktop.inspector.empty"),
            Some(ui::snap_id!("desktop.inspector")),
        )
        .flex()
        .flex_1()
        .w_full()
        .h_full()
        .items_center()
        .justify_center()
        .text_size(px(14.0))
        .text_color(palette.text_secondary)
        .child("No Selection")
        .into_any_element()
}

fn build_right_sidebar_from_projection(
    proj: &retained::RightSidebarProjection,
    weak_shell: &WeakEntity<DesktopShellView>,
) -> AnyElement {
    let key = format!(
        "desktop.inspector.scroll.{}.{:?}.{:?}",
        proj.workspace_id,
        proj.doc_id.as_deref(),
        proj.effective
    );
    let content = match (proj.effective, proj.doc_id.as_deref()) {
        (Some(DocInspectorTab::Outline), Some(id)) => ui::ViewElement::new(outline::OutlinePanel {
            shell: weak_shell.clone(),
            doc: id.to_owned(),
            workspace: proj.workspace_id.clone(),
            pane_id: proj.pane_id,
            tab_id: proj.pane_tab_id,
            writable: proj.writable,
            rows: Rc::clone(&proj.rows),
            header_state: proj.header_state.clone(),
            scroll_map: proj.scroll_map.clone(),
            locale: proj.locale,
            theme: proj.theme,
            scroll_key: key.into(),
            palette: proj.palette,
        })
        .into_any_element(),
        _ => empty_inspector_content(proj.palette),
    };
    build_right_sidebar_shell(
        &proj.tabs,
        proj.effective,
        proj.width,
        proj.direction,
        content,
        proj.palette,
        weak_shell,
    )
}

pub(super) fn build_right_sidebar_element(
    tab: DocInspectorTab,
    doc_id: Option<&str>,
    width: f32,
    direction: ui::Direction,
    shell: &mut DesktopShellView,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let workspace_id = shell.state.store.active_workspace().id.clone();
    let scope = doc_id.map(|doc| shell.doc_scope(doc));
    let epoch = scope.as_ref().and_then(|scope| shell.scope_epoch(scope));
    let contributed: Option<AnyView> = shell.contributions.sidebar_view(tab, scope, epoch, cx);
    let pane = shell.state.split.active();
    let pane_id = pane.id;
    let pane_tab_id = pane.active_tab().id;
    let route = pane.active_route().clone();
    let resolved_doc = doc_id.or_else(|| route.doc_id());
    let mut tabs = available_tabs(&route).to_vec();
    if let Some(doc) = resolved_doc {
        if shell.comments_available(doc) {
            tabs.push(DocInspectorTab::Comments);
        }
        let scope = shell.doc_scope(doc);
        let contributed_tabs = |placement| {
            (shell.contributions.shown_tabs(&scope, placement, cx))
                .map(|tab| DocInspectorTab::Contributed(tab.id))
                .collect::<Vec<_>>()
        };
        tabs.splice(0..0, contributed_tabs(SidebarTabPlacement::BeforeBuiltIn));
        tabs.extend(contributed_tabs(SidebarTabPlacement::AfterBuiltIn));
    }
    let effective = tabs
        .contains(&tab)
        .then_some(tab)
        .or_else(|| effective_tab(&route, tab));
    let key = format!("desktop.inspector.scroll.{workspace_id}.{resolved_doc:?}.{effective:?}");
    let shell_entity = cx.entity();
    let weak_shell = cx.weak_entity();
    let locale = shell.state.locale();
    let theme = shell.state.theme;
    let content = match (effective, resolved_doc) {
        (Some(DocInspectorTab::Info), Some(id)) => {
            ui::ViewElement::new(properties::Properties::new(
                shell_entity.clone(),
                id.to_owned(),
                workspace_id.clone(),
                key.into(),
                properties::PropertiesLocation::Inspector,
                true,
                palette,
            ))
            .into_any_element()
        }
        (Some(DocInspectorTab::Outline), Some(id)) => {
            let writable = shell.editor_host().pane_page_writable(pane_id, id)
                && !shell.is_pane_readonly(pane_id, pane_tab_id, id);
            let (_, rows) = shell
                .retained_sidebars
                .outline_cache
                .sync(&shell.state.store, id);
            ui::ViewElement::new(outline::OutlinePanel {
                shell: weak_shell.clone(),
                doc: id.to_owned(),
                workspace: workspace_id.clone(),
                pane_id,
                tab_id: pane_tab_id,
                writable,
                rows,
                header_state: shell.retained_sidebars.outline_header_state.clone(),
                scroll_map: shell.retained_sidebars.outline_scroll_map.clone(),
                locale,
                theme,
                scroll_key: key.into(),
                palette,
            })
            .into_any_element()
        }
        (Some(DocInspectorTab::Frame), Some(id)) => ui::ViewElement::new(frame_panel::FramePanel {
            shell: shell_entity.clone(),
            doc: id.to_owned(),
            workspace: workspace_id.clone(),
            scroll_key: key.into(),
            palette,
        })
        .into_any_element(),
        (Some(DocInspectorTab::Comments), Some(id)) => {
            ui::ViewElement::new(comments::CommentsPanel {
                shell: shell_entity.clone(),
                doc: id.to_owned(),
                palette,
            })
            .into_any_element()
        }
        (Some(DocInspectorTab::Contributed(_)), Some(_)) => div()
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .children(contributed)
            .into_any_element(),
        (Some(DocInspectorTab::Journal), _) => {
            super::journals::journal_month_picker(key.into(), palette, shell_entity)
                .into_any_element()
        }
        _ => empty_inspector_content(palette),
    };
    let tab_metas: Vec<(DocInspectorTab, (&'static str, &'static str, &'static [u8]))> = tabs
        .into_iter()
        .map(|target| (target, tab_meta_from_shell(target, shell, locale)))
        .collect();
    build_right_sidebar_shell(
        &tab_metas,
        effective,
        width,
        direction,
        content,
        palette,
        &weak_shell,
    )
}

fn inspector_tab_btn(
    target: DocInspectorTab,
    (id, label, icon): (&'static str, &'static str, &'static [u8]),
    current: Option<DocInspectorTab>,
    style: SwitcherStyle,
    shell: WeakEntity<DesktopShellView>,
) -> Stateful<Div> {
    let active = current == Some(target);
    let anchor = Rc::new(Cell::new(Bounds::default()));
    let anchor_capture = anchor.clone();
    let mut btn = div()
        .id(id)
        .snapshot(
            ui::snap_id!("{id}"),
            Some(ui::snap_id!("desktop.inspector")),
        )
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
    let theme = style.mode;
    btn.interactivity()
        .tooltip(ui_kit::static_tooltip(move |_, _| {
            anchored()
                .anchor(Anchor::TopCenter)
                .attach(anchor.get(), Anchor::BottomCenter)
                .offset(point(px(0.0), px(TOOLTIP_GAP)))
                .child(
                    tooltip_bubble(label, theme)
                        .shadow(crate::theme_shadow(theme, "--affine-shadow-1"))
                        .snapshot(
                            ui::snap_id!("desktop.inspector.tab.tooltip"),
                            Some(ui::snap_id!("desktop.shell.root")),
                        )
                        .snapshot_text(label),
                )
        }));
    btn.child(svg().data(icon).size(px(20.0)).text_color(if active {
        style.active_icon
    } else {
        style.inactive_icon
    }))
    .on_click(move |_, _, app| {
        if !active && let Some(shell) = shell.upgrade() {
            shell.update(app, |this, cx| {
                this.state.inspector_tab = Some(target);
                cx.notify();
            });
        }
    })
}

pub(super) fn section_title(label: &'static str, palette: DesktopPalette) -> Div {
    div()
        .text_size(px(14.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_primary)
        .child(label)
}
