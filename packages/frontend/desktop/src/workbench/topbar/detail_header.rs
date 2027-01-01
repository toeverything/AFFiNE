//! The header of a pane: the mode switch, the title, and the actions of a document, or the
//! navigation and the actions of a document list.

use affine_i18n::Key;
use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use ui::{
    AnyElement, Bounds, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, Styled, canvas, div, point, prelude::FluentBuilder, px, svg,
};

use super::{
    ControlId, DesktopShellView, DocTarget, HEADER_HEIGHT, HeaderOverlay, HeaderPosition,
    TIGHT_SPLIT_JOURNAL_BADGE_WIDTH, button, button_with_hover, glyph, icon_button, icon_frame,
    render_explorer_readonly_badge, render_readonly_sqlite_badge, render_template_badge,
    render_topbar_lock_control, sidebar_switch,
};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG, INFO_ICON_SVG,
    SIDEBAR_TOGGLE_SVG, STAR_FILLED_SVG, STAR_ICON_SVG,
    split_view::{DesktopRoute, DocViewMode},
};

/// Whether the header shows its lock button. A narrow header (`hide_doc_actions`) keeps only
/// the button of a locked page, and the `More` menu offers the lock in its place.
pub(super) fn shows_lock_button(
    can_toggle_lock: bool,
    pane_locked: bool,
    hide_doc_actions: bool,
) -> bool {
    can_toggle_lock && (pane_locked || !hide_doc_actions)
}

pub(in crate::workbench) fn render_detail_header(
    shell: &DesktopShellView,
    position: HeaderPosition,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> (AnyElement, bool) {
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
    let compact_journal = journal && width < if split_visible { 460.0 } else { 420.0 };
    let tight_journal = journal && width < if split_visible { 400.0 } else { 340.0 };
    let tight_split_journal = tight_journal && split_visible;
    let hide_doc_actions = width < 300.0;
    let readonly = shell.is_workspace_readonly();
    let explorer = matches!(
        route,
        DesktopRoute::AllDocs | DesktopRoute::Collection(_) | DesktopRoute::Tag(_)
    );
    let show_sidebar_switch =
        first && !shell.state.sidebar.open && !shell.tab_strip_has_sidebar_switch();
    let inset = if tight_split_journal || (explorer && readonly && width < 160.0) {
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
    // The split target reaches under some controls. Their hitboxes stop pointer events there.
    let block_split_target = |control: Stateful<ui::Div>| {
        control.when(split_visible, |control| control.block_mouse_except_scroll())
    };
    let pane_id = pane.id;
    let split_indicator = split_visible.then(|| {
        let ControlId { element, snapshot } = id("split_indicator");
        ui::ViewElement::new(crate::split_view::SplitIndicator {
            shell: cx.entity(),
            pane: pane_id,
            element,
            snapshot,
            palette,
            right,
            width,
            folded: first && last,
            top: bottom - HEADER_HEIGHT,
        })
    });
    let mut header = div()
        .id(("desktop.workbench.topbar", index))
        .snapshot(
            if index == 0 {
                ui::snap_id!("desktop.workbench.topbar")
            } else {
                ui::snap_id!("desktop.pane.{index}.topbar")
            },
            Some(ui::snap_id!("desktop.workbench")),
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
        .border_color(palette.border)
        .children(split_indicator);
    if show_sidebar_switch {
        header = header.child(
            block_split_target(sidebar_switch("topbar-sidebar-toggle", palette, cx))
                .snapshot(
                    ui::snap_id!("desktop.topbar.sidebar_toggle"),
                    Some(ui::snap_id!("desktop.workbench.topbar")),
                )
                .w(px(icon_width)),
        );
    }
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
        block_split_target(icon_button(
            id("inspector_toggle"),
            SIDEBAR_TOGGLE_SVG,
            false,
            palette,
            cx.listener(|this, _, _, cx| {
                this.state.toggle_inspector();
                cx.notify();
            }),
        ))
        .w(px(icon_width))
    });
    let outer_controls =
        u8::from(show_sidebar_switch) + u8::from(split_visible) + u8::from(show_inspector_toggle);
    let control_width = icon_width + gap;
    let remaining = width - 2.0 * inset - control_width * f32::from(outer_controls);
    let journal_badge_width = if tight_split_journal {
        TIGHT_SPLIT_JOURNAL_BADGE_WIDTH
    } else if compact_journal {
        64.0
    } else {
        76.0
    };
    let locale = shell.state.locale();
    let readonly_badge = || {
        render_readonly_sqlite_badge(
            id("readonly_sqlite_badge"),
            Key::ShellWorkbenchReadOnly.t(locale),
            palette,
            journal.then_some(journal_badge_width),
        )
    };
    let Some(entry) = doc_entry else {
        let content = div().min_w_0().flex_1().flex().items_center().gap(px(8.0));
        let content = if route == &DesktopRoute::Journals {
            let badge_width = if readonly { 84.0 } else { 0.0 };
            let avail = (remaining - badge_width).max(0.0);
            let candidate_today = DesktopShellView::journal_today_width(locale, narrow, true) + 8.0;
            let show_today = shell.state.journal_date(pane) != shell.state.today_date
                && !hide_doc_actions
                && avail >= candidate_today + 82.0;
            let float_today = show_today && avail >= 800.0 + 2.0 * candidate_today;
            let picker_width = if show_today && !float_today {
                (avail - candidate_today).max(0.0)
            } else {
                avail
            };
            let picker_slot = div()
                .relative()
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(DesktopShellView::journal_week_picker(
                    index,
                    picker_width,
                    split_visible,
                    palette,
                    cx,
                ))
                .children(float_today.then(|| {
                    div()
                        .absolute()
                        .right(px(0.0))
                        .flex()
                        .items_center()
                        .child(shell.journal_today_button(index, narrow, true, palette, cx))
                }));
            content
                .children(readonly.then(readonly_badge))
                .child(picker_slot)
                .children(
                    (show_today && !float_today)
                        .then(|| shell.journal_today_button(index, narrow, true, palette, cx)),
                )
        } else {
            let title = SharedString::from(shell.route_title(route));
            header = header.snapshot_text(title.clone());
            if route == &DesktopRoute::Trash {
                let trailing = [
                    readonly.then(|| readonly_badge().into_any_element()),
                    inspector_toggle.map(IntoElement::into_any_element),
                    None,
                    None,
                ];
                let header = DesktopShellView::trash_header(
                    header.snapshot_text(Key::ShellWorkbenchTrash.t(locale)),
                    trailing,
                    index,
                    palette,
                    cx,
                );
                return (header, false);
            }
            if explorer {
                // The split indicator is absolute and takes no space in the row.
                let inline_width = remaining + control_width * f32::from(u8::from(split_visible));
                let badge_budget = (inline_width - gap - 24.0).clamp(0.0, 84.0);
                let badge_width = if badge_budget < 64.0 {
                    badge_budget.min(24.0)
                } else {
                    badge_budget
                };
                let trailing = [
                    readonly.then(|| {
                        render_explorer_readonly_badge(
                            id("readonly_sqlite_badge"),
                            Key::ShellWorkbenchReadOnly.t(locale),
                            palette,
                            shell.state.theme,
                            badge_width,
                        )
                        .into_any_element()
                    }),
                    inspector_toggle.map(IntoElement::into_any_element),
                ];
                let reserved = if readonly { badge_width + gap } else { 0.0 };
                return DesktopShellView::docs_explorer_header(
                    header,
                    trailing.into_iter().flatten().collect(),
                    index,
                    (remaining - reserved, inline_width - reserved),
                    palette,
                    cx,
                );
            }
            content
                .child(title_label(title))
                .children(readonly.then(readonly_badge))
        };
        let header = header
            .child(content)
            .children(inspector_toggle)
            .into_any_element();
        return (header, false);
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
        .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench.topbar")))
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
        let btn = block_split_target(icon_button(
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
        ))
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
            let label = title_label(shell.route_title(route).into());
            title = if writable {
                let target = target.clone();
                let original = entry.meta.title.clone();
                title.child(
                    block_split_target(button(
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
                    ))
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
                Key::ShellWorkbenchTemplate.t(locale),
                shell.state.theme,
            ));
        }
    }
    header = header.children(readonly.then(readonly_badge));
    let show_collaborators = width >= 360.0;
    let collaborator_limit = if narrow { 1 } else { 3 };
    if journal {
        let lock_width = if !shows_lock_button(can_toggle_lock, pane_locked, hide_doc_actions) {
            0.0
        } else if pane_locked {
            78.0 + gap
        } else {
            control_width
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
        let show_today = !hide_doc_actions;
        let show_journal_divider = !tight_journal;
        let today_width = if show_today {
            DesktopShellView::journal_today_width(locale, tight_journal, false) + gap
        } else {
            0.0
        };
        let divider_width = if show_journal_divider { 1.0 + gap } else { 0.0 };
        let collab_width = if show_collaborators {
            let width = crate::cloud::chrome::collaborators_width(
                shell,
                pane_id,
                &entry.meta.id,
                collaborator_limit,
            );
            if width > 0.0 { width + gap } else { 0.0 }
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
            - today_width
            - divider_width
            - collab_width
            - share_width;
        header = header.child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(DesktopShellView::journal_week_picker(
                    index,
                    calendar_width,
                    split_visible,
                    palette,
                    cx,
                )),
        );
        if show_journal_template {
            header = header.child(render_template_badge(
                id("template_badge"),
                Key::ShellWorkbenchTemplate.t(locale),
                shell.state.theme,
            ));
        }
        if show_today {
            header =
                header.child(shell.journal_today_button(index, tight_journal, false, palette, cx));
        }
        if show_journal_divider {
            header = header.child(
                div()
                    .w(px(1.0))
                    .h(px(20.0))
                    .flex_shrink(0.0)
                    .bg(palette.border),
            );
        }
    }
    if shows_lock_button(can_toggle_lock, pane_locked, hide_doc_actions) {
        let lock_target = target.clone();
        let lock = render_topbar_lock_control(
            index,
            pane_locked,
            icon_width,
            locale,
            shell.state.theme,
            palette,
            cx.listener(move |this, _, _, cx| {
                if lock_target.activate(this) {
                    this.toggle_pane_lock(lock_target.pane, lock_target.tab, &lock_target.doc);
                    cx.notify();
                }
            }),
        );
        header = if split_visible {
            header.child(
                div()
                    .flex()
                    .flex_shrink(0.0)
                    .block_mouse_except_scroll()
                    .child(lock),
            )
        } else {
            header.child(lock)
        };
    }
    if show_doc_actions {
        let favorite = entry.meta.is_favorite;
        let can_favorite = shell.can_favorite_in_workspace();
        let target = target.clone();
        header = header.child(
            block_split_target(icon_frame(
                id("favorite"),
                !can_favorite,
                palette,
                cx.listener(move |this, _, _, cx| {
                    if target.activate(this) && this.can_favorite_in_workspace() {
                        this.toggle_favorite_with_toast(
                            &FavoriteRef::new(FavoriteKind::Doc, &target.doc),
                            cx,
                        );
                    }
                }),
            ))
            .child(if favorite {
                glyph(STAR_FILLED_SVG, palette.accent)
            } else {
                glyph(STAR_ICON_SVG, palette.text_secondary)
            }),
        );
    }
    if show_doc_actions {
        let target = target.clone();
        let info = crate::peek_view::anchored_tooltip(
            block_split_target(icon_button(
                id("doc_info"),
                INFO_ICON_SVG,
                false,
                palette,
                cx.listener(move |this, _, window, cx| {
                    if target.activate(this) {
                        this.show_header_overlay(HeaderOverlay::info(target.clone()), window, cx);
                    }
                }),
            )),
            Key::ShellWorkbenchViewInfo.t(locale),
            shell.state.theme,
            ui::snap_id!("desktop.topbar.doc_info.tooltip"),
            Some(ui::snap_id!("desktop.shell.root")),
        );
        header = header.child(info);
    }
    // A trashed document has no document menu, as `PageHeaderMenuButton` of `0.27.5` returns
    // nothing for it.
    if !entry.meta.trashed {
        let menu_target = target.clone();
        // The open menu of this header keeps its anchor, so the menu follows the button on each frame.
        let menu_anchor = shell
            .refresh_header_menu_anchor(&target, hide_doc_actions)
            .unwrap_or_default();
        let more_bounds = menu_anchor.clone();
        let header_top = bottom - HEADER_HEIGHT;
        header = header.child(
            block_split_target(icon_button(
                id("more"),
                ui_tokens::icons::MORE_HORIZONTAL.svg.as_bytes(),
                false,
                palette,
                cx.listener(move |this, _, window, cx| {
                    if menu_target.activate(this) {
                        this.show_header_overlay(
                            HeaderOverlay::menu(
                                menu_target.clone(),
                                menu_anchor.clone(),
                                hide_share,
                            ),
                            window,
                            cx,
                        );
                    }
                }),
            ))
            .w(px(icon_width))
            .relative()
            .child(
                canvas(
                    // The menu opens below the header row, at the right edge of the button.
                    move |bounds, _, _| {
                        more_bounds.set(Some(Bounds::from_corners(
                            point(bounds.left(), px(header_top)),
                            point(bounds.right(), px(bottom)),
                        )))
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            ),
        );
    }
    if !journal {
        header = header.child(div().flex_1().min_w_0());
    }
    let show_present = !journal && mode == DocViewMode::Edgeless && width >= 400.0;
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
            block_split_target(icon_frame(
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
            ))
            .size(px(24.0))
            .child(
                svg()
                    .data(playground::edgeless::PRESENTATION_ICON)
                    .size(px(24.0))
                    .text_color(palette.text_secondary),
            ),
        );
    }
    if show_collaborators {
        header = header.child(ui::ViewElement::new(crate::cloud::chrome::Collaborators {
            shell: cx.entity(),
            pane: pane_id,
            index,
            limit: collaborator_limit,
            palette,
        }));
    }
    if !hide_share {
        let sharing_disabled = shell.workspace_sharing_disabled();
        header = header.child(
            share_button(
                id("share"),
                Key::ShellWorkbenchShare.t(locale),
                shell.doc_is_published(&target.doc),
                sharing_disabled,
                target,
                palette,
                cx,
            )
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
    (header.children(inspector_toggle).into_any_element(), false)
}

/// The primary web `Button` of the share menu: 32px tall, an 8px radius, 6px 8px padding,
/// a 16px icon and 12px medium text. The icon is `PublishIcon` for a published document, else
/// `LockIcon`.
fn share_button(
    id: ControlId,
    label: &'static str,
    published: bool,
    disabled: bool,
    target: DocTarget,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Stateful<ui::Div> {
    button_with_hover(
        id,
        disabled,
        palette.accent.opacity(0.88),
        palette,
        cx.listener(move |this, _, window, cx| {
            if !disabled && !this.workspace_sharing_disabled() && target.activate(this) {
                this.show_header_overlay(HeaderOverlay::share(target.clone()), window, cx);
            }
        }),
    )
    .rounded(px(8.0))
    .px(px(8.0))
    .gap(px(4.0))
    .bg(palette.accent)
    .when(disabled, |button| button.opacity(0.5))
    .text_size(px(12.0))
    .line_height(px(20.0))
    .font_weight(FontWeight::MEDIUM)
    .text_color(ui::white())
    .child(
        svg()
            .data(
                if published {
                    ui_tokens::icons::PUBLISH
                } else {
                    ui_tokens::icons::LOCK
                }
                .svg
                .as_bytes(),
            )
            .size(px(16.0))
            .text_color(ui::white()),
    )
    .snapshot_text(label)
    .child(label)
}
