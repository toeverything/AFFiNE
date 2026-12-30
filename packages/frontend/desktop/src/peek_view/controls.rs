//! Center Peek side/compact control bar and control actions.

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use ui::{
    Anchor, App, Bounds, ClipboardItem, Context, Div, Entity, Hsla, InteractiveElement,
    IntoElement, ParentElement, Pixels, StatefulInteractiveElement, Styled, Window, anchored,
    canvas, div, point, px, svg,
};

use crate::{
    CLOSE_ICON_SVG, DesktopFlexExt, DesktopPalette, INFO_ICON_SVG, SPLIT_ICON_SVG,
    split_view::DocViewMode,
    workbench::{BlockReveal, DesktopShellView},
};

use super::{
    COMPACT_CONTROLS_OFFSET, CONTROL_GAP, CONTROL_SIZE, PeekAction, PeekLayout, overlay_over,
};

#[derive(Clone, Copy)]
enum ControlAction {
    Peek(PeekAction),
    CopyLink,
    OpenInfo,
}

pub(super) fn render_controls(
    shell: &Entity<DesktopShellView>,
    layout: PeekLayout,
    palette: DesktopPalette,
    theme: ui_tokens::ThemeMode,
    button_bg: Hsla,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let (locale, has_link, has_info) = {
        let state = &shell.read(app).state;
        let doc = state.peek_view.doc_id.as_deref();
        // A missing target has no link, and only a document outside the trash has information.
        (
            state.locale(),
            doc.is_some_and(|id| state.store.get_doc(id).is_some()),
            doc.is_some_and(|id| state.is_openable_doc(id)),
        )
    };
    let mut make = |id: &'static str,
                    snapshot: ui::SnapshotId,
                    label: &'static str,
                    icon: &'static [u8],
                    action| {
        let enabled = match action {
            ControlAction::CopyLink => has_link,
            ControlAction::OpenInfo => has_info,
            ControlAction::Peek(_) => true,
        };
        let anchor = window.use_keyed_state(
            (ui::ElementId::from("peek-control-anchor"), id),
            app,
            |_, _| Rc::new(Cell::new(Bounds::default())),
        );
        control(
            shell,
            id,
            snapshot,
            icon,
            action,
            palette,
            button_bg,
            (label, theme, anchor.read(app).clone(), enabled),
        )
    };
    let close = make(
        "peek-close",
        ui::snap_id!("desktop.peek.close"),
        Key::ShellSurfacePeekClose.t(locale),
        CLOSE_ICON_SVG,
        ControlAction::Peek(PeekAction::Close),
    );
    let expand = make(
        "peek-open-current",
        ui::snap_id!("desktop.peek.open_current"),
        Key::ShellSurfacePeekExpand.t(locale),
        ui_tokens::icons::EXPAND_FULL.svg.as_bytes(),
        ControlAction::Peek(PeekAction::OpenInCurrentPane),
    );
    let new_tab = make(
        "peek-open-new-tab",
        ui::snap_id!("desktop.peek.open_new_tab"),
        Key::ShellSurfacePeekNewTab.t(locale),
        ui_tokens::icons::OPEN_IN_NEW.svg.as_bytes(),
        ControlAction::Peek(PeekAction::OpenInNewTab),
    );
    let split = (!layout.compact).then(|| {
        make(
            "peek-open-split",
            ui::snap_id!("desktop.peek.open_split"),
            Key::ShellSurfacePeekSplit.t(locale),
            SPLIT_ICON_SVG,
            ControlAction::Peek(PeekAction::OpenInSplitView),
        )
    });
    let copy_link = make(
        "peek-copy-link",
        ui::snap_id!("desktop.peek.copy_link"),
        Key::ShellSurfacePeekCopy.t(locale),
        ui_tokens::icons::LINK.svg.as_bytes(),
        ControlAction::CopyLink,
    );
    let open_info = make(
        "peek-open-info",
        ui::snap_id!("desktop.peek.open_info"),
        Key::ShellSurfacePeekInfo.t(locale),
        INFO_ICON_SVG,
        ControlAction::OpenInfo,
    );

    if layout.compact {
        div()
            .absolute()
            .left(px(layout.controls_left))
            .top(px(layout.controls_top))
            .w(px(layout.controls_width))
            .h(px(COMPACT_CONTROLS_OFFSET))
            .p(px(CONTROL_GAP))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(CONTROL_GAP))
                    .child(expand)
                    .child(new_tab)
                    .child(copy_link)
                    .child(open_info),
            )
            .child(close)
    } else {
        let mut column = div()
            .absolute()
            .left(px(layout.controls_left))
            .top(px(layout.controls_top))
            .flex()
            .flex_col()
            .gap(px(layout.control_gap))
            .child(close)
            .child(expand)
            .child(new_tab)
            .children(split)
            .child(copy_link)
            .child(open_info);
        if layout.scroll_controls {
            column.style().overflow.y = Some(ui::Overflow::Scroll);
            column.style().max_size.height = Some(px(layout.controls_max_height).into());
        }
        column
    }
}

fn control(
    shell: &Entity<DesktopShellView>,
    id: &'static str,
    snapshot: ui::SnapshotId,
    icon: &'static [u8],
    action: ControlAction,
    palette: DesktopPalette,
    background: Hsla,
    (label, theme, anchor, enabled): (
        &'static str,
        ui_tokens::ThemeMode,
        Rc<Cell<Bounds<Pixels>>>,
        bool,
    ),
) -> impl IntoElement + use<> {
    let shell = shell.clone();
    let hover_bg = overlay_over(background, palette.hover_overlay);
    let anchor_capture = anchor.clone();
    let mut button = div()
        .id(id)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.peek.modal")))
        .relative()
        .w(px(CONTROL_SIZE))
        .h(px(CONTROL_SIZE))
        .flex_shrink(0.0)
        .rounded(px(8.0))
        .bg(background)
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_, window, app| {
            app.stop_propagation();
            if enabled {
                shell.update(app, |shell, cx| {
                    dispatch_control_action(shell, action, window, cx);
                });
            }
        })
        .child(
            svg()
                .data(icon)
                .size(px(20.0))
                .text_color(palette.text_secondary)
                .opacity(if enabled { 1.0 } else { 0.4 }),
        );
    if enabled {
        button = button
            .cursor_pointer()
            .hover(move |style| style.bg(hover_bg));
    }
    // Use the button bounds with the native tooltip timer.
    button = button.child(
        canvas(
            move |bounds, _, _| anchor_capture.set(bounds),
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0(),
    );
    button
        .interactivity()
        .tooltip(ui_kit::static_tooltip(move |_, _| {
            anchored()
                .anchor(Anchor::BottomCenter)
                .attach(anchor.get(), Anchor::TopCenter)
                .offset(point(px(0.0), px(-TOOLTIP_GAP)))
                .child(
                    tooltip_bubble(label, theme)
                        .snapshot(
                            ui::snap_id!("desktop.peek.control.tooltip"),
                            Some(ui::snap_id!("desktop.peek.modal")),
                        )
                        .snapshot_text(label),
                )
        }));
    button
}

fn dispatch_control_action(
    shell: &mut DesktopShellView,
    action: ControlAction,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    match action {
        ControlAction::Peek(PeekAction::OpenInNewTab) => {
            #[cfg(target_arch = "wasm32")]
            if shell.state.web_chrome
                && let Some(doc_id) = shell.state.peek_view.doc_id.clone()
            {
                let mode = (shell.state.peek_view.mode)
                    .or_else(|| shell.state.openable_doc_mode(&doc_id))
                    .unwrap_or(DocViewMode::Page);
                shell.sync_editors(cx);
                let url = shell.peek_new_tab_url(&doc_id, mode);
                shell.save_local_workspaces();
                crate::wasm_entry::open_document_tab(&url, "_blank", "noopener");
                shell.state.peek_view.close();
                cx.notify();
                return;
            }
            promote_peek(shell, PeekAction::OpenInNewTab, cx);
        }
        ControlAction::Peek(peek_action) => {
            promote_peek(shell, peek_action, cx);
        }
        ControlAction::CopyLink => {
            if let Some(doc_id) = shell.state.peek_view.doc_id.clone()
                && let Some(link) = shell.peek_doc_url(&doc_id)
            {
                cx.write_to_clipboard(ClipboardItem::new_string(link));
                shell.notify_copied_link(cx);
            }
        }
        ControlAction::OpenInfo => {
            if shell
                .state
                .peek_view
                .doc_id
                .as_deref()
                .is_some_and(|id| shell.state.is_openable_doc(id))
            {
                shell.open_peek_info(window, cx);
            }
        }
    }
}

fn promote_peek(
    shell: &mut DesktopShellView,
    action: PeekAction,
    cx: &mut Context<DesktopShellView>,
) {
    shell.sync_editors(cx);
    if let Some(promotion) = shell.state.promote_peek(action)
        && let Some(selection) = promotion.selection
        && (!selection.block_ids.is_empty() || !selection.element_ids.is_empty())
    {
        let reveal = if promotion.mode == DocViewMode::Edgeless || !selection.element_ids.is_empty()
        {
            BlockReveal::Edgeless {
                block_ids: selection.block_ids,
                element_ids: selection.element_ids,
            }
        } else {
            BlockReveal::Page(selection.block_ids)
        };
        shell.queue_block_reveal(promotion.workspace_id, promotion.doc_id, reveal);
    }
    cx.notify();
}

pub(crate) const TOOLTIP_GAP: f32 = 5.0;

pub(crate) fn tooltip_bubble(label: &'static str, theme: ui_tokens::ThemeMode) -> Div {
    let tokens = crate::theme_tokens_for(theme);
    div()
        .px(px(12.0))
        .py(px(5.0))
        .rounded(px(4.0))
        .bg(crate::theme_color(
            tokens,
            "--affine-v2-tooltips-background",
            tokens.background_primary,
        ))
        .text_color(crate::theme_color(
            tokens,
            "--affine-v2-tooltips-foreground",
            tokens.text_primary,
        ))
        .font_family(ui_tokens::FONT_SANS)
        .text_size(px(14.0))
        .line_height(px(22.0))
        .whitespace_nowrap()
        .child(label)
}

pub(crate) fn anchored_tooltip<E>(
    el: E,
    label: &'static str,
    theme: ui_tokens::ThemeMode,
    snapshot: ui::SnapshotId,
    parent: Option<ui::SnapshotId>,
) -> E
where
    E: InteractiveElement + ParentElement + Styled,
{
    let anchor = Rc::new(Cell::new(Bounds::default()));
    let anchor_capture = anchor.clone();
    let mut el = el.relative().child(
        canvas(
            move |bounds, _, _| anchor_capture.set(bounds),
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0(),
    );
    el.interactivity()
        .tooltip(ui_kit::static_tooltip(move |_, _| {
            anchored()
                .anchor(Anchor::TopCenter)
                .attach(anchor.get(), Anchor::BottomCenter)
                .offset(point(px(0.0), px(TOOLTIP_GAP)))
                .child(
                    tooltip_bubble(label, theme)
                        .shadow(crate::theme_shadow(theme, "--affine-shadow-1"))
                        .snapshot(snapshot.clone(), parent.clone())
                        .snapshot_text(label),
                )
        }));
    el
}
