//! Grouped row key construction and collapsible group headers for `DocsExplorer`.

use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    AnyElement, App, Div, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};
use ui_kit::LogicalStyled as _;
use ui_tokens::icons;

use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG, JOURNAL_ICON_SVG,
    STAR_FILLED_SVG, STAR_ICON_SVG,
    doc_store::{DesktopDocMeta, DocViews},
};

use super::{
    Controls, DocRowKey, ExplorerGroup, ExplorerState, GROUP_HEADER_PREFIX, GroupHeaderIcon,
};

pub(crate) fn build_grouped_row_keys(
    groups: &[ExplorerGroup],
    docs_by_id: &HashMap<&str, &DesktopDocMeta>,
    views: &DocViews,
    collapsed: &BTreeSet<String>,
    (selecting, selected): (bool, &BTreeSet<String>),
) -> Vec<DocRowKey> {
    let mut keys = Vec::new();
    for group in groups {
        let is_collapsed = collapsed.contains(&group.key);
        let selected_count = if selecting && !selected.is_empty() {
            group
                .doc_ids
                .iter()
                .filter(|id| selected.contains(*id))
                .count()
        } else {
            0
        };
        let header_meta = DesktopDocMeta {
            id: format!("{GROUP_HEADER_PREFIX}{}", group.key),
            title: group.label.clone(),
            summary: format!(
                "{is_collapsed}:{selected_count}:{selecting}:{:?}",
                group.icon
            ),
            default_mode: DocMode::Page,
            page_width: None,
            tags: Vec::new(),
            is_favorite: false,
            trashed: false,
            journal_date: None,
            updated_date_ms: None,
            updated_at_ms: group.doc_ids.len() as i64,
            outgoing_refs: Vec::new(),
        };
        keys.push(DocRowKey::explorer(&header_meta, views).full_width());
        if is_collapsed {
            continue;
        }
        for doc_id in group.doc_ids.iter() {
            if let Some(doc) = docs_by_id.get(doc_id.as_str()).copied() {
                keys.push(DocRowKey::explorer(doc, views).in_group(&group.key));
            }
        }
    }
    keys
}

fn header_icon(icon: GroupHeaderIcon, palette: DesktopPalette) -> Option<AnyElement> {
    let svg_icon = |data: &'static [u8], color| {
        div()
            .size(px(18.0))
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .justify_center()
            .child(svg().data(data).size(px(15.0)).text_color(color))
            .into_any_element()
    };
    match icon {
        GroupHeaderIcon::None => None,
        GroupHeaderIcon::TagDot(rgb) => Some(
            div()
                .size(px(16.0))
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(8.0))
                        .rounded(px(4.0))
                        .bg(ui::rgb(rgb & 0x00ff_ffff)),
                )
                .into_any_element(),
        ),
        GroupHeaderIcon::Favorite(true) => Some(svg_icon(STAR_FILLED_SVG, palette.accent)),
        GroupHeaderIcon::Favorite(false) => Some(svg_icon(STAR_ICON_SVG, palette.text_muted)),
        GroupHeaderIcon::Page => Some(svg_icon(DOC_ICON_SVG, palette.text_secondary)),
        GroupHeaderIcon::Edgeless => Some(svg_icon(EDGELESS_ICON_SVG, palette.text_secondary)),
        GroupHeaderIcon::Journal => Some(svg_icon(JOURNAL_ICON_SVG, palette.text_secondary)),
        GroupHeaderIcon::PageWidth => Some(svg_icon(
            icons::PAGE_WIDTH.svg.as_bytes(),
            palette.text_secondary,
        )),
        GroupHeaderIcon::Member => Some(svg_icon(
            icons::MEMBER.svg.as_bytes(),
            palette.text_secondary,
        )),
        GroupHeaderIcon::Template => Some(svg_icon(
            icons::TEMPLATE.svg.as_bytes(),
            palette.text_secondary,
        )),
        GroupHeaderIcon::Checkbox(true) => Some(svg_icon(
            icons::CHECKBOX_CHECKED_LINEAR.svg.as_bytes(),
            palette.accent,
        )),
        GroupHeaderIcon::Checkbox(false) => Some(svg_icon(
            icons::CHECKBOX_UNCHECKED.svg.as_bytes(),
            palette.text_muted,
        )),
    }
}

/// `DocGroupHeader` of `0.27.5`: `<label> · <count>`, the `selected/total` count in select mode,
/// and two 24 px targets for the collapse toggle and `Select all`.
/// Hover shows their glyph and label. The targets take clicks on the first frame.
pub(crate) fn render_group_header(
    group: &ExplorerGroup,
    collapsed: bool,
    (selecting, writable): (bool, bool),
    selected: &BTreeSet<String>,
    palette: DesktopPalette,
    controls: &Controls,
    app: &App,
) -> AnyElement {
    let key = group.key.clone();
    let hover_group = "desktop-explorer-group-hdr";
    let show_on_hover = |element: Div| {
        element.opacity(0.0).group_hover(hover_group, |mut style| {
            style.opacity = Some(1.0);
            style
        })
    };
    let state = &controls.shell.read(app).state;
    let (locale, theme) = (state.locale(), state.theme);
    let tertiary = crate::theme_color(
        crate::theme_tokens_for(theme),
        "--affine-v2-text-tertiary",
        crate::theme_tokens_for(theme).text_secondary,
    );
    let selected_count = if selected.is_empty() {
        0
    } else {
        group
            .doc_ids
            .iter()
            .filter(|id| selected.contains(*id))
            .count()
    };
    let all_selected = !group.doc_ids.is_empty() && selected_count == group.doc_ids.len();
    let meta = |states: Vec<(&'static str, bool)>| ui_kit::SnapshotMeta {
        fit: None,
        states: states
            .into_iter()
            .map(|(name, flag)| (name, ui_kit::SnapshotState::Flag(flag)))
            .collect(),
    };
    let markers = [
        ui_kit::snapshot_meta(&ui::snap_id!("desktop.explorer.group_header.{key}"), || {
            meta(vec![("expanded", !collapsed)])
        }),
        ui_kit::snapshot_meta(&ui::snap_id!("desktop.explorer.group_select.{key}"), || {
            meta(vec![
                ("expanded", !collapsed),
                ("select_mode", selecting),
                ("checked", all_selected),
            ])
        }),
    ];
    let chevron = if collapsed {
        icons::TOGGLE_RIGHT.svg.as_bytes()
    } else {
        icons::TOGGLE_DOWN.svg.as_bytes()
    };

    let select_btn = div()
        .id(("explorer-group-select", ui::hash(&key)))
        .snapshot(
            ui::snap_id!("desktop.explorer.group_select.{key}"),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .flex_shrink(0.0)
        .h(px(24.0))
        .flex()
        .items_center()
        .px(px(4.0))
        .rounded(px(4.0))
        .text_size(px(12.0))
        .line_height(px(20.0))
        .text_color(palette.text_secondary)
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_overlay))
        .child(show_on_hover(
            div()
                .snapshot(
                    ui::snap_id!("desktop.explorer.group_select_label.{key}"),
                    Some(ui::snap_id!("desktop.explorer.group_select.{key}")),
                )
                .child(if all_selected {
                    Key::ShellWorkbenchClearSelection.t(locale)
                } else {
                    Key::ShellWorkbenchSelectAll.t(locale)
                }),
        ))
        .on_click({
            let state = controls.state.clone();
            let focus = controls.focus.clone();
            let ids = Rc::clone(&group.doc_ids);
            move |_, window, app| {
                app.stop_propagation();
                window.focus(&focus, app);
                state.update(app, |state: &mut ExplorerState, cx| {
                    state.selecting = true;
                    if all_selected {
                        for id in ids.iter() {
                            state.selected.remove(id);
                        }
                    } else {
                        for id in ids.iter() {
                            state.selected.insert(id.clone());
                        }
                    }
                    state.popup = None;
                    cx.notify();
                });
            }
        });

    let icon = header_icon(group.icon, palette);
    let content = div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(4.0))
        .when(icon.is_none(), |content| content.pl(px(4.0)))
        .text_size(px(15.0))
        .line_height(px(24.0))
        .text_color(palette.text_secondary)
        .children(icon)
        .child(div().min_w_0().truncate().child(group.label.clone()))
        .child(div().flex_shrink(0.0).child("·"))
        .child(
            div()
                .flex_shrink(0.0)
                .child(group.doc_ids.len().to_string()),
        );

    div()
        .id(("explorer-group-header", ui::hash(&key)))
        .snapshot(
            ui::snap_id!("desktop.explorer.group_header.{key}"),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .group(hover_group)
        .w_full()
        .h(px(24.0))
        .px(px(4.0))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .hover(move |style| style.bg(palette.hover_overlay))
        .child(content)
        .when(selecting, |row| {
            row.child(
                div()
                    .flex_shrink(0.0)
                    .ms(px(12.0), ui::Direction::Ltr)
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .text_color(tertiary)
                    .child(format!("{selected_count}/{}", group.doc_ids.len())),
            )
        })
        .child(
            div()
                .id(("explorer-group-toggle", ui::hash(&group.key)))
                .snapshot(
                    ui::snap_id!("desktop.explorer.group_toggle.{}", group.key),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .size(px(24.0))
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(move |style| style.bg(palette.hover_overlay))
                .on_click({
                    let state = controls.state.clone();
                    let key = key.clone();
                    move |_, _, app| {
                        app.stop_propagation();
                        state.update(app, |state, cx| {
                            if !state.collapsed_groups.remove(&key) {
                                state.collapsed_groups.insert(key.clone());
                            }
                            state.popup = None;
                            cx.notify();
                        });
                    }
                })
                .child(show_on_hover(
                    div()
                        .snapshot(
                            ui::snap_id!("desktop.explorer.group_toggle_icon.{key}"),
                            Some(ui::snap_id!("desktop.explorer.group_toggle.{key}")),
                        )
                        .child(
                            svg()
                                .data(chevron)
                                .size(px(16.0))
                                .text_color(crate::theme_color(
                                    crate::theme_tokens_for(theme),
                                    "--affine-v2-icon-primary",
                                    crate::theme_tokens_for(theme).icon,
                                )),
                        ),
                )),
        )
        .child(div().flex_1())
        .when(writable, |row| row.child(select_btn))
        .children(markers.into_iter().flatten())
        .into_any_element()
}
