//! The header of a pane: the mode switch, the title, and the actions of a document, or the
//! navigation and the actions of a document list.

use std::{cell::Cell, rc::Rc};

use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    Stateful, Styled, canvas, div, prelude::FluentBuilder, px, svg,
};

use super::{
    ControlId, DesktopShellView, DocTarget, HEADER_HEIGHT, HeaderOverlay, HeaderPosition,
    TIGHT_SPLIT_JOURNAL_BADGE_WIDTH, button, button_with_hover, glyph, icon_button, icon_frame,
    render_readonly_sqlite_badge, render_template_badge, render_topbar_lock_control,
    sidebar_switch,
};
use crate::{
    CLOSE_ICON_SVG, DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG, INFO_ICON_SVG,
    SIDEBAR_TOGGLE_SVG, STAR_FILLED_SVG, STAR_ICON_SVG,
    split_view::{DesktopRoute, DocViewMode},
};

pub(in crate::workbench) fn render_detail_header(
    shell: &DesktopShellView,
    position: HeaderPosition,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let HeaderPosition {
        index,
        first,
        last,
        split_visible,
        width,
        right,
        bottom,
    } = position;
    let pane = &shell.state.split.panes[index];
    let mode = pane.active_mode();
    let route = pane.active_route();
    let doc_entry = route.doc_id().and_then(|id| shell.state.store.get_doc(id));
    let journal =
        doc_entry.is_some_and(|entry| entry.meta.journal_date.is_some() && !entry.meta.trashed);
    let narrow = width < 500.0;
    let hide_share = split_visible || width < 500.0;
    // The split close button adds a fourth control. Leave 100px for the week and Today.
    let compact_journal = journal && width < if split_visible { 460.0 } else { 420.0 };
    let tight_journal = journal && width < if split_visible { 400.0 } else { 340.0 };
    let tight_split_journal = tight_journal && split_visible;
    let hide_doc_actions = width < 300.0;
    let show_sidebar_switch =
        first && !shell.state.sidebar.open && !shell.tab_strip_has_sidebar_switch();
    let inset = if tight_split_journal {
        4.0
    } else if compact_journal {
        5.0
    } else if width < 360.0 {
        8.0
    } else {
        16.0
    };
    let gap = if compact_journal {
        2.0
    } else if narrow {
        4.0
    } else {
        8.0
    };
    let icon_width = if tight_split_journal {
        20.0
    } else if tight_journal {
        24.0
    } else {
        32.0
    };
    // Controls sit inside the header element, so a name and the pane index keep them apart.
    let id = |name: &'static str| {
        ControlId::new(
            (name, index),
            if index == 0 {
                ui::snap_id!("desktop.topbar.{name}")
            } else {
                ui::snap_id!("desktop.pane.{index}.topbar.{name}")
            },
        )
    };
    let mut header = div()
        .id(("desktop.workbench.topbar", index))
        .snapshot(
            if index == 0 {
                ui::snap_id!("desktop.workbench.topbar")
            } else {
                ui::snap_id!("desktop.pane.{index}.topbar")
            },
            Some("desktop.workbench"),
        )
        .relative()
        .flex()
        .items_center()
        .w_full()
        .h(px(HEADER_HEIGHT))
        .flex_shrink(0.0)
        .gap(px(gap))
        .px(px(inset))
        .bg(palette.bg_canvas)
        .text_color(palette.text_primary)
        .border_b(px(0.5))
        .border_color(palette.border);
    if show_sidebar_switch {
        header = header.child(
            sidebar_switch("topbar-sidebar-toggle", palette, cx)
                .snapshot(
                    ui::snap_id!("desktop.topbar.sidebar_toggle"),
                    Some("desktop.workbench.topbar"),
                )
                .w(px(icon_width)),
        );
    }
    let pane_id = pane.id;
    let split_indicator = split_visible.then(|| {
        let active = shell.state.split.active_pane == index;
        // A press anywhere on a pane focuses that pane, so the dots take no pointer input
        // of their own. A press on them reaches the title and buttons below.
        let ControlId { element, snapshot } = id("split_indicator");
        let indicator = div()
            .id(element)
            .snapshot(snapshot, Some("desktop.workbench.topbar"))
            .w(px(36.0))
            .h(px(if journal || route == &DesktopRoute::Journals {
                6.0
            } else {
                12.0
            }))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .hover(move |s| s.bg(palette.bg_hover))
            .gap(px(3.0))
            .children((0..3).map(|_| {
                div().w(px(3.0)).h(px(3.0)).rounded(px(1.5)).bg(if active {
                    palette.accent
                } else {
                    palette.border_strong
                })
            }));
        div()
            .absolute()
            .top_0()
            .left_0()
            .right(px(0.0))
            .flex()
            .justify_center()
            .child(indicator)
    });
    let close_split = split_visible.then(|| {
        icon_button(
            id("close_split"),
            CLOSE_ICON_SVG,
            false,
            palette,
            cx.listener(move |this, _, window, cx| {
                if let Some(index) = this
                    .state
                    .split
                    .panes
                    .iter()
                    .position(|pane| pane.id == pane_id)
                {
                    this.sync_editors(cx);
                    this.state.split.close_pane(index);
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                }
            }),
        )
        .w(px(icon_width))
    });
    let title_label = |name: SharedString| {
        div()
            .truncate()
            .text_size(px(16.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_primary)
            .child(name)
    };
    let show_inspector_toggle = last && shell.state.inspector_tab.is_none();
    let inspector_toggle = show_inspector_toggle.then(|| {
        icon_button(
            id("inspector_toggle"),
            SIDEBAR_TOGGLE_SVG,
            false,
            palette,
            cx.listener(|this, _, _, cx| {
                this.state.toggle_inspector();
                cx.notify();
            }),
        )
        .w(px(icon_width))
    });
    let outer_controls =
        u8::from(show_sidebar_switch) + u8::from(split_visible) + u8::from(show_inspector_toggle);
    let control_width = icon_width + gap;
    let remaining = width - 2.0 * inset - control_width * f32::from(outer_controls);
    let readonly = shell.is_workspace_readonly();
    let journal_badge_width = if tight_split_journal {
        TIGHT_SPLIT_JOURNAL_BADGE_WIDTH
    } else if compact_journal {
        64.0
    } else {
        76.0
    };
    let t = crate::i18n::workbench(&shell.state.display_language);
    let readonly_badge = || {
        render_readonly_sqlite_badge(
            id("readonly_sqlite_badge"),
            t.read_only,
            palette,
            journal.then_some(journal_badge_width),
        )
    };
    let Some(entry) = doc_entry else {
        let content = div().min_w_0().flex_1().flex().items_center().gap(px(8.0));
        let content = if route == &DesktopRoute::Journals {
            let badge_width = if readonly { 84.0 } else { 0.0 };
            content.children(readonly.then(readonly_badge)).child(
                div().min_w_0().flex_1().flex().justify_center().child(
                    DesktopShellView::journal_week_picker(
                        index,
                        remaining - badge_width,
                        false,
                        split_visible,
                        palette,
                        cx,
                    ),
                ),
            )
        } else {
            let title = SharedString::from(shell.state.route_title(route));
            header = header.snapshot_text(title.clone());
            if matches!(
                route,
                DesktopRoute::AllDocs
                    | DesktopRoute::Collection(_)
                    | DesktopRoute::Tag(_)
                    | DesktopRoute::Trash
            ) {
                let trailing = [
                    readonly.then(|| readonly_badge().into_any_element()),
                    inspector_toggle.map(IntoElement::into_any_element),
                    close_split.map(IntoElement::into_any_element),
                    split_indicator.map(IntoElement::into_any_element),
                ];
                if route == &DesktopRoute::Trash {
                    return DesktopShellView::trash_header(
                        header.snapshot_text(t.trash),
                        trailing,
                        index,
                        palette,
                        cx,
                    );
                }
                let badge_width = if readonly { 84.0 } else { 0.0 };
                return DesktopShellView::docs_explorer_header(
                    header,
                    trailing.into_iter().flatten().collect(),
                    index,
                    remaining - badge_width,
                    palette,
                    cx,
                );
            }
            content
                .child(title_label(title))
                .children(readonly.then(readonly_badge))
        };
        return header
            .child(content)
            .children(inspector_toggle)
            .children(close_split)
            .children(split_indicator)
            .into_any_element();
    };
    let share_width = 72.0;
    let mode_button_width = if tight_split_journal {
        18.0
    } else if tight_journal {
        19.0
    } else {
        24.0
    };
    let mode_padding = if compact_journal { 2.0 } else { 4.0 };
    let mode_gap = if compact_journal { 2.0 } else { 8.0 };
    let show_doc_actions = !journal && !hide_doc_actions;
    let target = DocTarget {
        workspace: shell.state.store.active_workspace().id.clone(),
        pane: pane.id,
        tab: pane.active_tab().id,
        doc: entry.meta.id.clone(),
    };
    let is_template = shell.state.store.doc_is_template(&entry.meta.id);
    let show_journal_template = journal && is_template && width > 400.0;
    let workspace_readonly = readonly;
    let pane_locked = shell.is_pane_locked(pane.id, pane.active_tab().id, &entry.meta.id);
    let can_toggle_lock = shell.can_edit_doc(&entry.meta.id);
    let effective_readonly = workspace_readonly || entry.meta.trashed || pane_locked;
    let writable = !effective_readonly && entry.is_hydrated();
    let ControlId { element, snapshot } = id("mode_switch");
    let mut modes = div()
        .id(element)
        .snapshot(snapshot, Some("desktop.workbench.topbar"))
        .p(px(mode_padding))
        .gap(px(mode_gap))
        .flex()
        .flex_shrink(0.0)
        .rounded(px(8.0))
        .bg(palette.bg_pill);
    for (choice, name, icon) in [
        (DocViewMode::Page, "mode.page", DOC_ICON_SVG),
        (DocViewMode::Edgeless, "mode.edgeless", EDGELESS_ICON_SVG),
    ] {
        if entry.meta.trashed && mode != choice {
            continue;
        }
        let target = target.clone();
        let btn = icon_button(
            id(name),
            icon,
            false,
            palette,
            cx.listener(move |this, _, _, cx| {
                if target.activate(this) && this.state.split.active().active_mode() != choice {
                    this.sync_editors(cx);
                    this.state.split.active_mut().set_mode(choice);
                    cx.notify();
                }
            }),
        )
        .w(px(mode_button_width))
        .h(px(24.0))
        .rounded(px(4.0))
        .when(mode == choice, |el| el.bg(palette.bg_elevated));
        modes = modes.child(btn);
    }
    header = header.child(modes);
    if !journal {
        let mut title = div().flex().items_center().min_w_0().gap(px(4.0));
        if let Some(edit) = &shell.title_edit
            && !edit.is_dialog()
            && edit.target == target
        {
            title = title.flex_1().child(edit.input.clone());
        } else {
            let label = title_label(shell.state.route_title(route).into());
            title = if writable {
                let target = target.clone();
                let original = entry.meta.title.clone();
                title.child(
                    button(
                        id("title"),
                        false,
                        palette,
                        cx.listener(move |this, _, window, cx| {
                            this.begin_title_edit(
                                target.clone(),
                                original.clone(),
                                palette,
                                window,
                                cx,
                            );
                        }),
                    )
                    .flex_shrink(1.0)
                    .min_w_0()
                    .px(px(4.0))
                    .child(label),
                )
            } else {
                title.child(label)
            };
        }
        header = header.child(title);
        if is_template {
            header = header.child(render_template_badge(
                id("template_badge"),
                t.template,
                shell.state.theme,
            ));
        }
    }
    header = header.children(readonly.then(readonly_badge));
    if journal {
        let lock_width = match (can_toggle_lock, pane_locked, hide_doc_actions) {
            (true, true, _) => 78.0 + gap,
            (true, false, false) => control_width,
            _ => 0.0,
        };
        let icons_width = f32::from(outer_controls + 1) * control_width + lock_width;
        let mode_width = 2.0 * (mode_button_width + mode_padding) + mode_gap + gap;
        let badge_width = if readonly {
            journal_badge_width + gap
        } else {
            0.0
        };
        let template_width = if show_journal_template {
            72.0 + gap
        } else {
            0.0
        };
        let share_width = if hide_share { 0.0 } else { share_width + gap };
        let calendar_width = width
            - 2.0 * inset
            - icons_width
            - mode_width
            - badge_width
            - template_width
            - share_width;
        header = header.child(div().min_w_0().flex_1().flex().items_center().child(
            DesktopShellView::journal_week_picker(
                index,
                calendar_width,
                !hide_doc_actions,
                split_visible,
                palette,
                cx,
            ),
        ));
        if show_journal_template {
            header = header.child(render_template_badge(
                id("template_badge"),
                t.template,
                shell.state.theme,
            ));
        }
    }
    if can_toggle_lock && (pane_locked || !hide_doc_actions) {
        let lock_target = target.clone();
        header = header.child(render_topbar_lock_control(
            index,
            pane_locked,
            icon_width,
            palette,
            cx.listener(move |this, _, _, cx| {
                if lock_target.activate(this) {
                    this.toggle_pane_lock(lock_target.pane, lock_target.tab, &lock_target.doc);
                    cx.notify();
                }
            }),
        ));
    }
    if show_doc_actions {
        let favorite = entry.meta.is_favorite;
        let target = target.clone();
        header = header.child(
            icon_frame(
                id("favorite"),
                readonly || entry.meta.trashed,
                palette,
                cx.listener(move |this, _, _, cx| {
                    if target.activate(this) && !this.is_workspace_readonly() {
                        this.state.store.toggle_favorite(&target.doc);
                        cx.notify();
                    }
                }),
            )
            .child(if favorite {
                glyph(STAR_FILLED_SVG, palette.accent)
            } else {
                glyph(STAR_ICON_SVG, palette.text_secondary)
            }),
        );
    }
    if show_doc_actions {
        let target = target.clone();
        header = header.child(icon_button(
            id("doc_info"),
            INFO_ICON_SVG,
            false,
            palette,
            cx.listener(move |this, _, window, cx| {
                if target.activate(this) {
                    this.show_header_overlay(HeaderOverlay::info(target.clone()), window, cx);
                }
            }),
        ));
    }
    let menu_target = target.clone();
    let menu_right = Rc::new(Cell::new(right - inset));
    let more_bounds = menu_right.clone();
    header = header.child(
        icon_button(
            id("more"),
            ui_tokens::icons::MORE_HORIZONTAL.svg.as_bytes(),
            false,
            palette,
            cx.listener(move |this, _, window, cx| {
                if menu_target.activate(this) {
                    this.show_header_overlay(
                        HeaderOverlay::menu(
                            menu_target.clone(),
                            menu_right.get(),
                            bottom,
                            hide_share,
                        ),
                        window,
                        cx,
                    );
                }
            }),
        )
        .w(px(icon_width))
        .relative()
        .child(
            canvas(
                move |bounds, _, _| more_bounds.set(f32::from(bounds.right())),
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        ),
    );
    if !journal {
        header = header.child(div().flex_1().min_w_0());
    }
    let show_present =
        !journal && !entry.meta.trashed && mode == DocViewMode::Edgeless && width >= 400.0;
    if show_present {
        let present_target = target.clone();
        let present_id = if index == 0 {
            id("present")
        } else {
            ControlId::new(
                ("present", index),
                ui::snap_id!("desktop.topbar.{index}.present"),
            )
        };
        header = header.child(
            icon_frame(
                present_id,
                false,
                palette,
                cx.listener(move |this, _, window, cx| {
                    if present_target.activate(this) {
                        this.editor_host.toggle_pane_presentation(
                            present_target.pane,
                            &present_target.doc,
                            window,
                            cx,
                        );
                        cx.notify();
                    }
                }),
            )
            .size(px(24.0))
            .child(
                svg()
                    .data(playground::edgeless::PRESENTATION_ICON)
                    .size(px(24.0))
                    .text_color(palette.text_secondary),
            ),
        );
    }
    if !narrow {
        header = header.children(crate::cloud::chrome::collaborators(
            shell,
            route.doc_id(),
            palette,
        ));
    }
    if !hide_share {
        header = header.child(
            share_button(id("share"), t.share, target, palette, cx)
                .when(journal, |button| button.w(px(share_width))),
        );
    }
    if !journal
        && last
        && shell.state.web_chrome
        && shell.state.inspector_tab.is_none()
        && (show_present || !hide_share)
    {
        header = header.child(
            div()
                .w(px(1.0))
                .h(px(20.0))
                .flex_shrink(0.0)
                .bg(palette.border),
        );
    }
    header
        .children(inspector_toggle)
        .children(close_split)
        .children(split_indicator)
        .into_any_element()
}

/// The primary web `Button` of the share menu: 32px tall, an 8px radius, 6px 8px padding,
/// a 16px icon and 12px medium text.
fn share_button(
    id: ControlId,
    label: &'static str,
    target: DocTarget,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Stateful<ui::Div> {
    button_with_hover(
        id,
        false,
        palette.accent.opacity(0.88),
        palette,
        cx.listener(move |this, _, window, cx| {
            if target.activate(this) {
                this.show_header_overlay(HeaderOverlay::share(target.clone()), window, cx);
            }
        }),
    )
    .rounded(px(8.0))
    .px(px(8.0))
    .gap(px(4.0))
    .bg(palette.accent)
    .text_size(px(12.0))
    .line_height(px(20.0))
    .font_weight(FontWeight::MEDIUM)
    .text_color(ui::white())
    .child(
        svg()
            .data(ui_tokens::icons::LOCK.svg.as_bytes())
            .size(px(16.0))
            .text_color(ui::white()),
    )
    .snapshot_text(label)
    .child(label)
}
