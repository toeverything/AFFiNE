//! Document headers and window-level desktop controls.

mod doc_link;
mod menu;
mod tabs;
mod title;

pub(super) use menu::{HeaderOverlay, render_header_overlay};
pub(super) use tabs::{SavedTabs, ThreePaneDrag, render_app_tabs, render_split_dividers};
pub(super) use title::TitleEdit;

use std::{cell::Cell, rc::Rc};

use ui::{
    Context, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, canvas, div, prelude::FluentBuilder, px,
    svg,
};

use super::{DesktopShellView, backdrop, interaction};
use crate::{
    CLOSE_ICON_SVG, DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG, INFO_ICON_SVG,
    SIDEBAR_TOGGLE_SVG, STAR_FILLED_SVG, STAR_ICON_SVG,
    split_view::{DesktopRoute, DocViewMode, PaneId},
};

pub(super) const HEADER_HEIGHT: f32 = 52.0;
pub(super) const APP_TABS_HEIGHT: f32 = 40.0;
pub(super) const SPLIT_BREAKPOINT: f32 = 640.0;
const TIGHT_SPLIT_JOURNAL_BADGE_WIDTH: f32 = 58.0;

#[derive(Clone, PartialEq, Eq)]
struct DocTarget {
    workspace: String,
    pane: PaneId,
    tab: u64,
    doc: String,
}

impl DocTarget {
    fn pane_index(&self, shell: &DesktopShellView) -> Option<usize> {
        (shell.state.store.active_workspace().id == self.workspace)
            .then(|| {
                shell.state.split.panes.iter().position(|pane| {
                    pane.id == self.pane
                        && pane.active_tab().id == self.tab
                        && pane.active_route().doc_id() == Some(self.doc.as_str())
                })
            })
            .flatten()
    }

    fn activate(&self, shell: &mut DesktopShellView) -> bool {
        let Some(index) = self.pane_index(shell) else {
            return false;
        };
        shell.state.split.focus_pane(index);
        true
    }
}

/// The element identity and the snapshot ID of one control.
#[derive(Clone)]
pub(super) struct ControlId {
    element: ElementId,
    snapshot: ui::SnapshotId,
}

impl ControlId {
    fn new(element: impl Into<ElementId>, snapshot: ui::SnapshotId) -> Self {
        Self {
            element: element.into(),
            snapshot,
        }
    }
}

impl From<&'static str> for ControlId {
    fn from(name: &'static str) -> Self {
        Self::new(name, ui::snap_id!("{name}"))
    }
}

pub(super) fn button(
    id: impl Into<ControlId>,
    disabled: bool,
    palette: DesktopPalette,
    on_click: impl Fn(&ui::ClickEvent, &mut Window, &mut ui::App) + 'static,
) -> Stateful<ui::Div> {
    button_with_hover(id, disabled, palette.bg_hover, palette, on_click)
}

fn button_with_hover(
    id: impl Into<ControlId>,
    disabled: bool,
    hover: ui::Hsla,
    palette: DesktopPalette,
    on_click: impl Fn(&ui::ClickEvent, &mut Window, &mut ui::App) + 'static,
) -> Stateful<ui::Div> {
    let ControlId { element, snapshot } = id.into();
    let element = div()
        .id(element)
        .snapshot(snapshot, Some("desktop.workbench.topbar"))
        .h(px(32.0))
        .flex_shrink(0.0)
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center();
    if disabled {
        element.opacity(0.3).cursor(ui::CursorStyle::Arrow)
    } else {
        element
            .tab_index(0)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .focus_visible(move |s| s.bg(palette.bg_active))
            .on_click(on_click)
    }
}

fn glyph(icon: &'static [u8], color: ui::Hsla) -> impl IntoElement {
    svg().data(icon).w(px(18.0)).h(px(18.0)).text_color(color)
}

/// A square icon button: a 4px radius and the hover overlay of the web `IconButton`.
fn icon_frame(
    id: impl Into<ControlId>,
    disabled: bool,
    palette: DesktopPalette,
    on_click: impl Fn(&ui::ClickEvent, &mut Window, &mut ui::App) + 'static,
) -> Stateful<ui::Div> {
    button_with_hover(id, disabled, palette.hover_overlay, palette, on_click)
        .w(px(32.0))
        .rounded(px(4.0))
}

fn icon_button(
    id: impl Into<ControlId>,
    icon: &'static [u8],
    disabled: bool,
    palette: DesktopPalette,
    on_click: impl Fn(&ui::ClickEvent, &mut Window, &mut ui::App) + 'static,
) -> Stateful<ui::Div> {
    icon_frame(id, disabled, palette, on_click).child(glyph(icon, palette.text_secondary))
}

fn render_readonly_sqlite_badge(
    ControlId { element, snapshot }: ControlId,
    label: &'static str,
    palette: DesktopPalette,
    journal_width: Option<f32>,
) -> impl IntoElement {
    div()
        .id(element)
        .snapshot(snapshot, Some("desktop.workbench.topbar"))
        .flex_shrink(0.0)
        .rounded(px(4.0))
        .px(px(8.0))
        .py(px(2.0))
        .bg(palette.bg_pill)
        .text_size(px(12.0))
        .when_some(journal_width, |badge, width| {
            let tight = width == TIGHT_SPLIT_JOURNAL_BADGE_WIDTH;
            badge
                .w(px(width))
                .px(px(if tight { 4.0 } else { 5.0 }))
                .text_size(px(if tight { 11.0 } else { 12.0 }))
                .flex()
                .justify_center()
        })
        .font_weight(FontWeight::MEDIUM)
        .line_height(px(20.0))
        .text_color(palette.text_secondary)
        .child(label)
}

fn render_template_badge(
    ControlId { element, snapshot }: ControlId,
    label: &'static str,
    theme: ui_tokens::ThemeMode,
) -> impl IntoElement {
    let tokens = crate::theme_tokens_for(theme);
    let bg = crate::theme_color(
        tokens,
        "--affine-v2-button-templateLabelBackground",
        tokens.background_secondary,
    );
    let fg = crate::theme_color(tokens, "--affine-v2-button-primary", tokens.text_primary);
    div()
        .id(element)
        .snapshot(snapshot, Some("desktop.workbench.topbar"))
        .flex_shrink(0.0)
        .rounded(px(4.0))
        .px(px(8.0))
        .py(px(2.0))
        .bg(bg)
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .line_height(px(20.0))
        .text_color(fg)
        .child(label)
}

pub(super) fn sidebar_switch(
    id: &'static str,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Stateful<ui::Div> {
    icon_button(
        id,
        SIDEBAR_TOGGLE_SVG,
        false,
        palette,
        cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)),
    )
    .on_mouse_move(cx.listener(DesktopShellView::hover_sidebar))
}

pub(super) struct HeaderPosition {
    pub index: usize,
    pub first: bool,
    pub last: bool,
    pub split_visible: bool,
    pub width: f32,
    pub right: f32,
    pub bottom: f32,
}

pub(super) fn render_detail_header(
    shell: &DesktopShellView,
    position: HeaderPosition,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement + use<> {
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
        header = header
            .child(sidebar_switch("desktop.topbar.sidebar_toggle", palette, cx).w(px(icon_width)));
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
    let inspector_toggle = last.then(|| {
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
    let outer_controls = u8::from(show_sidebar_switch) + u8::from(split_visible) + u8::from(last);
    let control_width = icon_width + gap;
    let remaining = width - 2.0 * inset - control_width * f32::from(outer_controls);
    let readonly = shell.state.store.is_readonly_sqlite();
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
            content
                .child(title_label(title))
                .children(readonly.then(readonly_badge))
        };
        return header
            .child(content)
            .children(inspector_toggle)
            .children(close_split)
            .children(split_indicator);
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
    let workspace_readonly = shell.is_workspace_readonly();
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
        header = header.child(super::page_header::render_topbar_lock_control(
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
                    if target.activate(this) {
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

#[cfg(test)]
mod tests {
    use image::GenericImageView;
    use ui::{
        AppContext, Application, Bounds, Entity, HeadlessPlatform, Render, WindowBounds,
        WindowOptions, point, size,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, register_desktop_fonts};

    fn relative_luminance([r, g, b, _]: [u8; 4]) -> f32 {
        let linear = |channel: u8| {
            let channel = f32::from(channel) / 255.0;
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    struct TestHeader(Entity<DesktopShellView>, f32);

    impl Render for TestHeader {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.0.update(cx, |shell, cx| {
                render_detail_header(
                    shell,
                    HeaderPosition {
                        index: 0,
                        first: true,
                        last: true,
                        split_visible: false,
                        width: self.1,
                        right: self.1,
                        bottom: HEADER_HEIGHT,
                    },
                    crate::palette_for(ThemeMode::Light),
                    cx,
                )
            })
        }
    }

    fn render_header(state: DesktopAppState, width: u32) -> ui::FrameSnapshot {
        let platform = HeadlessPlatform::new(width, 80, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let header = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
            cx.open_window(WindowOptions::default(), |_, cx| {
                let shell = cx.new(|cx| DesktopShellView::new(state, cx));
                cx.new(|_| TestHeader(shell, width as f32))
            })
            .unwrap()
        });
        platform.windows().pop().unwrap().request_frame();
        app.update(|cx| {
            header
                .update(cx, |_, window, _| window.frame_snapshot().clone())
                .unwrap()
        })
    }

    #[test]
    fn document_header_orders_actions_around_the_spacer() {
        for (mode, width, controls) in [
            (
                DocViewMode::Page,
                640,
                &["favorite", "doc_info", "more", "share", "inspector_toggle"][..],
            ),
            (
                DocViewMode::Edgeless,
                640,
                &[
                    "favorite",
                    "doc_info",
                    "more",
                    "present",
                    "share",
                    "inspector_toggle",
                ][..],
            ),
            (
                DocViewMode::Edgeless,
                499,
                &[
                    "favorite",
                    "doc_info",
                    "more",
                    "present",
                    "inspector_toggle",
                ][..],
            ),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.navigate_active_pane(DesktopRoute::Doc("doc-board".into()));
            state.split.active_mut().set_mode(mode);
            let frame = render_header(state, width);
            let title = frame.elements["desktop.topbar.title"].bounds;
            let mut right = title.x + title.width;
            for control in controls {
                let button = &frame.elements[&format!("desktop.topbar.{control}")];
                assert!(button.interactive, "{control}");
                assert!(button.bounds.x >= right, "{control}");
                right = button.bounds.x + button.bounds.width;
            }
            assert!(right <= width as f32);
            if width < 500 {
                assert!(!frame.elements.contains_key("desktop.topbar.share"));
            }
        }
    }

    #[test]
    fn present_requires_edgeless_and_at_least_400_pixels_in_the_pane() {
        for (mode, width, trashed, visible) in [
            (DocViewMode::Page, 1280, false, false),
            (DocViewMode::Edgeless, 399, false, false),
            (DocViewMode::Edgeless, 400, false, true),
            (DocViewMode::Edgeless, 1280, false, true),
            (DocViewMode::Edgeless, 1280, true, false),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.navigate_active_pane(DesktopRoute::Doc("doc-board".into()));
            state.split.active_mut().set_mode(mode);
            if trashed {
                assert!(state.store.trash_doc("doc-board", 1_000));
            }
            let frame = render_header(state, width);
            assert_eq!(
                frame.elements.contains_key("desktop.topbar.present"),
                visible
            );
            if visible {
                let present = &frame.elements["desktop.topbar.present"];
                assert_eq!((present.bounds.width, present.bounds.height), (24.0, 24.0));
                assert!(present.interactive);
            }
        }
    }

    #[test]
    fn trashed_journal_uses_the_normal_document_header() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.navigate_active_pane(DesktopRoute::Doc("doc-journal-today".into()));
        assert!(state.store.trash_doc("doc-journal-today", 1_000));
        let frame = render_header(state, 640);
        assert!(frame.elements.contains_key("desktop.topbar.doc_info"));
        assert!(!frame.elements.contains_key("desktop.topbar.journal_week"));
        assert!(!frame.elements.contains_key("desktop.topbar.today"));
    }

    #[test]
    fn non_document_topbar_titles_have_contrast_in_dark_theme() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let shell = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut state =
                            DesktopAppState::seed_showcase(ThemeMode::Dark, "2026-12-02");
                        state.web_chrome = true;
                        DesktopShellView::new(state, cx)
                    })
                },
            )
            .expect("desktop window")
        });
        let window = platform.windows().pop().expect("headless window");

        for route in [DesktopRoute::Trash, DesktopRoute::AllDocs] {
            app.update(|cx| {
                shell
                    .update(cx, |view, _, cx| {
                        view.state.navigate_active_pane(route.clone());
                        cx.notify();
                    })
                    .expect("navigate to route");
            });
            window.request_frame();
            platform.run_until_parked();

            app.update(|cx| {
                shell
                    .update(cx, |_, window, _| {
                        let header =
                            window.frame_snapshot().elements["desktop.workbench.topbar"].bounds;
                        assert_eq!(header.y, 0.0);
                        let sidebar_width = header.x as u32;
                        assert!(sidebar_width > 0);
                        let frame = window.render_to_image().expect("offscreen frame");
                        assert_eq!(frame.dimensions(), (1280, 800));

                        // Sample the canvas to the right of the title.
                        let background =
                            relative_luminance(frame.get_pixel(sidebar_width + 160, 26).0);
                        let title_pixels = frame.view(sidebar_width + 12, 12, 148, 28);
                        let bright_pixels = title_pixels
                            .pixels()
                            .filter(|(_, _, pixel)| {
                                (relative_luminance(pixel.0) + 0.05) / (background + 0.05) >= 4.5
                            })
                            .count();
                        assert!(
                            bright_pixels >= 20,
                            "{route:?} title has only {bright_pixels} pixels with 4.5:1 contrast"
                        );
                    })
                    .expect("read topbar frame");
            });
        }
    }

    #[test]
    fn template_badge_appears_when_doc_is_marked_template() {
        let mut plain = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        plain.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
        let without_badge = render_header(plain, 640);
        assert!(
            !without_badge
                .elements
                .contains_key("desktop.topbar.template_badge")
        );

        let mut marked = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        assert!(marked.store.set_doc_is_template("doc-arch", true));
        marked.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
        let with_badge = render_header(marked, 640);
        assert!(
            with_badge
                .elements
                .contains_key("desktop.topbar.template_badge")
        );

        let mut journal = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        assert!(journal.store.set_doc_is_template("doc-journal-today", true));
        journal.navigate_active_pane(DesktopRoute::Doc("doc-journal-today".into()));
        let narrow_journal = render_header(journal, 380);
        assert!(
            !narrow_journal
                .elements
                .contains_key("desktop.topbar.template_badge")
        );

        if let Some(dir) =
            std::env::var_os("AFFINE_SETTINGS_EVIDENCE").map(std::path::PathBuf::from)
        {
            std::fs::create_dir_all(&dir).expect("evidence folder");
            for (name, theme) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
                let platform = HeadlessPlatform::new(1280, 800, 1.0);
                let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
                let shell = app.update(|cx| {
                    register_desktop_fonts(cx).expect("desktop fonts");
                    cx.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(1280.0), px(800.0)),
                            ))),
                            ..WindowOptions::default()
                        },
                        |_, cx| {
                            cx.new(|cx| {
                                let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
                                state.store.set_doc_is_template("doc-arch", true);
                                state.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
                                DesktopShellView::new(state, cx)
                            })
                        },
                    )
                    .expect("desktop window")
                });
                let window = platform.windows().pop().expect("headless window");
                window.request_frame();
                platform.run_until_parked();
                app.update(|cx| {
                    shell
                        .update(cx, |_, window, _| {
                            assert!(
                                window
                                    .frame_snapshot()
                                    .elements
                                    .contains_key("desktop.topbar.template_badge")
                            );
                            window
                                .render_to_image()
                                .expect("offscreen topbar render")
                                .save(dir.join(format!("topbar-template-{name}.png")))
                                .expect("save topbar png");
                        })
                        .expect("capture topbar");
                });
            }
        }
    }
}
