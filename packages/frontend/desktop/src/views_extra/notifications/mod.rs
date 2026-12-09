//! Sidebar `Notifications` menu row and anchored `0.27.5` inbox popover.

mod entry;

use std::{cell::Cell, rc::Rc};

use ui::{
    AnyElement, App, Bounds, Context, Entity, FontWeight, Global, InteractiveElement, IntoElement,
    KeyBinding, MouseButton, ParentElement, Pixels, RenderOnce, StatefulInteractiveElement, Styled,
    Window, actions, canvas, div, prelude::FluentBuilder as _, px, svg,
};

use super::{button, button_with_fill, display_time, vertical_scroll};
use crate::{
    DesktopFlexExt as _, DesktopPalette, DesktopShellView,
    cloud::{DesktopCloudState, notifications::InboxAction},
    i18n::{CommentsNotificationsStrings, comments_notifications, notification_popover},
    sidebar_tree::nav_row,
};
use entry::row;

const ROOT: &str = "notifications";
const SNAPSHOT_ROOT: &str = "desktop.notifications";
const POPOVER_WIDTH: f32 = 376.0;
const POPOVER_MAX_HEIGHT: f32 = 464.0;
const POPOVER_EMPTY_HEIGHT: f32 = 264.0;
const POPOVER_HEADER_HEIGHT: f32 = 46.0;
const POPOVER_PADDING: f32 = 8.0;
const POPOVER_BORDER: f32 = 1.0;
const POPOVER_ROW_ESTIMATE: f32 = 92.0;
const POPOVER_LIST_VERTICAL_PAD: f32 = 12.0;
const POPOVER_EDGE_MARGIN: f32 = 8.0;
const POPOVER_SIDEBAR_GAP: f32 = 8.0;

const POPOVER_CHROME_HEIGHT: f32 =
    POPOVER_HEADER_HEIGHT + POPOVER_PADDING * 2.0 + POPOVER_BORDER * 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PopoverRect {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

pub(crate) fn popover_rect(
    viewport: (f32, f32),
    sidebar_width: f32,
    top_hint: f32,
    trigger_bounds: Option<Bounds<Pixels>>,
    entry_count: usize,
    has_footer: bool,
) -> PopoverRect {
    let native_tabs_h = (top_hint - 36.0).max(0.0);
    let min_top = native_tabs_h + POPOVER_EDGE_MARGIN;
    let width = (viewport.0 - POPOVER_EDGE_MARGIN * 2.0)
        .clamp(0.0, POPOVER_WIDTH)
        .min(viewport.0.max(0.0));
    let max_height = (viewport.1 - min_top - 12.0).clamp(0.0, POPOVER_MAX_HEIGHT);
    let desired_height = if entry_count == 0 {
        POPOVER_EMPTY_HEIGHT
    } else {
        let rows_height = entry_count as f32 * POPOVER_ROW_ESTIMATE + POPOVER_LIST_VERTICAL_PAD;
        let footer_height = if has_footer { 48.0 } else { 4.0 };
        (POPOVER_CHROME_HEIGHT + rows_height + footer_height).clamp(224.0, POPOVER_MAX_HEIGHT)
    };
    let height = desired_height.min(max_height);

    let preferred_left = if sidebar_width > 0.0 {
        sidebar_width + POPOVER_SIDEBAR_GAP
    } else if let Some(bounds) = trigger_bounds {
        f32::from(bounds.origin.x + bounds.size.width) + POPOVER_SIDEBAR_GAP + 8.0
    } else {
        12.0
    };
    let max_left = (viewport.0 - width - POPOVER_EDGE_MARGIN).max(POPOVER_EDGE_MARGIN);
    let left = preferred_left.clamp(POPOVER_EDGE_MARGIN, max_left);

    let anchor_top = trigger_bounds.map_or(
        native_tabs_h + crate::sidebar::NOTIFICATIONS_ROW_TOP_OFFSET,
        |bounds| f32::from(bounds.origin.y),
    );
    let max_top = (viewport.1 - height - 12.0).max(min_top);
    let top = anchor_top.clamp(min_top, max_top);

    PopoverRect {
        left,
        top,
        width,
        height,
    }
}

fn unread_badge_label(unread: usize, may_have_more: bool) -> String {
    if unread > 99 {
        "99+".to_owned()
    } else {
        match (unread, may_have_more) {
            (0, true) => "•".to_owned(),
            (count, true) => format!("{count}+"),
            (count, false) => count.to_string(),
        }
    }
}

/// Standard `0.27.5` sidebar `MenuItem` for `Notifications` (only shown when signed in).
pub(crate) fn sidebar_row(
    cloud: &DesktopCloudState,
    trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    language: &str,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let inbox = &cloud.notifications;
    if !inbox.available() {
        return None;
    }
    let unread = inbox.unread();
    let show_badge = unread > 0 || inbox.may_have_more_unread();
    let t = comments_notifications(language);
    let measure = canvas(
        move |area, _, _| trigger_bounds.set(Some(area)),
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0();
    Some(
        nav_row(
            "notifications-trigger",
            ui_tokens::icons::NOTIFICATION.svg.as_bytes(),
            t.notifications,
            inbox.visible,
            palette,
        )
        .relative()
        .snapshot(
            ui::snap_id!("desktop.notifications.trigger"),
            Some("desktop.sidebar"),
        )
        .snapshot_text(t.notifications)
        .child(measure)
        .when(show_badge, |trigger| {
            trigger.child(
                div()
                    .flex_shrink(0.0)
                    .min_w(px(16.0))
                    .h(px(16.0))
                    .px(px(4.0))
                    .rounded(px(4.0))
                    .bg(palette.accent)
                    .text_color(ui::white())
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(unread_badge_label(unread, inbox.may_have_more_unread())),
            )
        })
        .on_mouse_down(ui::MouseButton::Left, |_, window, _| {
            window.prevent_default()
        })
        .on_click(cx.listener(|shell, _, _, cx| {
            shell.state.sidebar.dismiss_popups();
            shell.toggle_notifications(cx);
        }))
        .into_any_element(),
    )
}

pub(crate) fn unavailable_popup(
    shell: &DesktopShellView,
    viewport: (f32, f32),
    (sidebar_width, tab_height): (f32, f32),
    hide_popovers: bool,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let inbox = &shell.cloud.notifications;
    if !inbox.visible
        || inbox.available()
        || hide_popovers
        || shell.cloud.dialog.is_some()
        || shell.collab.invite.is_some()
        || shell.collab.history.is_some()
        || shell.public_reader.is_open()
    {
        return None;
    }
    let rect = popover_rect(
        viewport,
        sidebar_width,
        tab_height + 36.0,
        shell.state.sidebar.notifications_trigger_bounds.get(),
        0,
        false,
    );
    Some(popup(
        shell,
        palette,
        rect,
        crate::motion::OverlayPresenceStyle::STATIC,
        cx,
    ))
}

pub(crate) fn popup(
    shell: &DesktopShellView,
    palette: DesktopPalette,
    rect: PopoverRect,
    presence: crate::motion::OverlayPresenceStyle,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let inbox = &shell.cloud.notifications;
    let language = shell.state.display_language.as_str();
    let t = comments_notifications(language);
    let body_min_h = (rect.height - POPOVER_CHROME_HEIGHT).max(160.0);
    let copy = notification_popover(language);
    let has_entries = inbox.unread() > 0 || inbox.may_have_more_unread();

    let content = if !inbox.available() {
        empty_state(copy.sign_in_title, copy.description, body_min_h, palette).child(
            button_with_fill(
                "notifications-sign-in",
                copy.sign_in,
                palette,
                true,
                Some(palette.accent),
            )
            .snapshot(
                ui::snap_id!("desktop.notifications.sign_in"),
                Some(SNAPSHOT_ROOT),
            )
            .on_click(cx.listener(|shell, _, _, cx| {
                shell.cloud.notifications.visible = false;
                shell.open_cloud_sign_in(None, None, String::new(), cx);
            })),
        )
    } else if has_entries {
        let mut rows = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .py(px(6.0));
        for entry in inbox.entries.iter().filter(|entry| !entry.read) {
            rows = rows.child(row(entry, t, palette, inbox.busy, cx));
        }
        if let Some(error) = &inbox.error {
            rows = rows.child(inline_error(error, t, palette, !inbox.busy, cx));
        } else if inbox.has_more() {
            rows = rows.child(div().w_full().pt(px(4.0)).flex().justify_center().child(
                action_pill("notifications-more", t.load_more, palette, !inbox.busy).on_click(
                    cx.listener(|shell, _, _, cx| {
                        if shell.cloud.notifications.visible {
                            shell.run_inbox_action(InboxAction::List, cx);
                        }
                    }),
                ),
            ));
        }
        rows
    } else if inbox.busy {
        loading_state(t.loading_notifications, body_min_h, palette)
    } else if let Some(error) = &inbox.error {
        error_empty_state(error, t.retry, body_min_h, palette, cx)
    } else {
        empty_state(
            t.no_new_notifications,
            copy.description,
            body_min_h,
            palette,
        )
    };

    let header = div()
        .absolute()
        .left(px(POPOVER_PADDING))
        .right(px(POPOVER_PADDING))
        .top(px(POPOVER_PADDING))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .px(px(8.0))
        .pt(px(4.0))
        .pb(px(10.0))
        .h(px(POPOVER_HEADER_HEIGHT))
        .flex_shrink(0.0)
        .border_b_1()
        .border_color(palette.border)
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(t.notifications),
        )
        .when(
            has_entries && inbox.visible && presence.accepts_input,
            |header| {
                header.child(ui::ViewElement::new(InboxMenu {
                    shell: cx.entity(),
                    label: copy.delete_all,
                    palette,
                }))
            },
        );

    div()
        .absolute()
        .inset_0()
        .when(presence.accepts_input, |root| {
            root.child(
                div()
                    .absolute()
                    .inset_0()
                    .id("notifications-dismiss")
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.cloud.notifications.visible = false;
                        cx.notify();
                    })),
            )
        })
        .child(
            presence.wrap(
                div()
                    .id(ROOT)
                    .snapshot(ui::snap_id!("{SNAPSHOT_ROOT}"), Some("desktop.shell.root"))
                    .block_mouse_except_scroll()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .p(px(POPOVER_PADDING))
                    .border_1()
                    .border_color(palette.border)
                    .rounded(px(12.0))
                    .bg(palette.bg_elevated)
                    .shadow(crate::theme_shadow(
                        shell.state.theme,
                        "--affine-popover-shadow",
                    ))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .font_family(ui_tokens::FONT_SANS)
                    .text_color(palette.text_primary)
                    .pt(px(POPOVER_PADDING + POPOVER_HEADER_HEIGHT))
                    .child(vertical_scroll("notifications-scroll", content))
                    .child(header)
                    .into_any_element(),
                crate::motion::OverlayTransform::POPOVER_SLIDE_FADE,
            ),
        )
        .into_any_element()
}

actions!(inbox_menu, [CloseInboxMenu]);

#[derive(Default)]
struct InboxMenuBinding;

impl Global for InboxMenuBinding {}

fn ensure_inbox_menu_keybinding(app: &mut App) {
    if !app.has_global::<InboxMenuBinding>() {
        app.set_global(InboxMenuBinding);
        app.bind_keys([KeyBinding::new("escape", CloseInboxMenu, Some("InboxMenu"))]);
    }
}

struct InboxMenu {
    shell: Entity<DesktopShellView>,
    label: &'static str,
    palette: DesktopPalette,
}

impl RenderOnce for InboxMenu {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state("notifications-actions", app, |_, cx| {
            (false, cx.focus_handle(), Rc::new(Cell::new(None)))
        });
        let (open, focus, bounds) = state.read(app).clone();
        let close = state.clone();
        let outside = state.clone();
        let keyboard = state.clone();
        let action_close = state.clone();
        let action_focus = focus.clone();
        let trigger_focus = focus.clone();
        let menu_focus = focus.clone();
        let palette = self.palette;
        let busy = self.shell.read(app).cloud.notifications.busy;
        let trigger = div()
            .id("notifications-more-actions")
            .snapshot(
                ui::snap_id!("desktop.notifications.actions"),
                Some(SNAPSHOT_ROOT),
            )
            .track_focus(&focus)
            .tab_index(0)
            .relative()
            .size(px(26.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_color))
            .child(
                svg()
                    .data(ui_tokens::icons::MORE_HORIZONTAL.svg.as_bytes())
                    .size(px(18.0))
                    .text_color(palette.text_secondary),
            )
            .child(
                canvas(move |area, _, _| bounds.set(Some(area)), |_, (), _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .on_click(move |_, window, app| {
                ensure_inbox_menu_keybinding(app);
                window.focus(&trigger_focus, app);
                state.update(app, |state, cx| {
                    state.0 = !state.0;
                    cx.notify();
                });
                window.refresh();
            });
        let menu = open.then(|| {
            div()
                .absolute()
                .right(px(0.0))
                .top(px(28.0))
                .min_w(px(190.0))
                .p(px(4.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.border)
                .bg(palette.bg_elevated)
                .shadow(crate::theme_shadow(
                    self.shell.read(app).state.theme,
                    "--affine-menu-shadow",
                ))
                .occlude()
                .on_mouse_down(MouseButton::Left, move |_, window, app| {
                    window.focus(&menu_focus, app);
                })
                .on_mouse_down_out(move |event, _, app| {
                    if !outside
                        .read(app)
                        .2
                        .get()
                        .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        outside.update(app, |state, cx| {
                            state.0 = false;
                            cx.notify();
                        });
                    }
                })
                .child(
                    button("notifications-read-all", "", palette, !busy)
                        .rounded(px(4.0))
                        .snapshot(
                            ui::snap_id!("desktop.notifications.read_all"),
                            Some(SNAPSHOT_ROOT),
                        )
                        .snapshot_text(self.label)
                        .gap(px(8.0))
                        .child(
                            svg()
                                .data(ui_tokens::icons::DELETE.svg.as_bytes())
                                .size(px(16.0))
                                .text_color(palette.text_secondary),
                        )
                        .child(self.label)
                        .on_click(move |_, window, app| {
                            if busy {
                                return;
                            }
                            close.update(app, |state, cx| {
                                state.0 = false;
                                cx.notify();
                            });
                            self.shell.update(app, |shell, cx| {
                                if shell.cloud.notifications.visible {
                                    shell.run_inbox_action(InboxAction::ReadAll, cx);
                                }
                            });
                            window.refresh();
                        }),
                )
        });
        div()
            .relative()
            .when(open, |el| el.key_context("InboxMenu"))
            .on_action(move |_: &CloseInboxMenu, window, app| {
                if action_close.read(app).0 {
                    action_close.update(app, |state, cx| {
                        state.0 = false;
                        cx.notify();
                    });
                    window.focus(&action_focus, app);
                    window.prevent_default();
                    window.refresh();
                }
            })
            .child(trigger)
            .children(menu)
            .capture_key_down(move |event, window, app| {
                if event.keystroke.key == "escape" && keyboard.read(app).0 {
                    keyboard.update(app, |state, cx| {
                        state.0 = false;
                        cx.notify();
                    });
                    window.focus(&focus, app);
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
    }
}

fn state_icon_circle(icon: &'static [u8], color: ui::Hsla, palette: DesktopPalette) -> ui::Div {
    div()
        .size(px(40.0))
        .flex_shrink(0.0)
        .rounded(px(20.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_center()
        .child(svg().data(icon).size(px(24.0)).text_color(color))
}

fn loading_state(label: &'static str, min_h: f32, palette: DesktopPalette) -> ui::Div {
    div()
        .w_full()
        .h(px(min_h))
        .px(px(28.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .child(state_icon_circle(
            ui_tokens::icons::NOTIFICATION.svg.as_bytes(),
            palette.text_secondary,
            palette,
        ))
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .child(label),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0))
                .pt(px(2.0))
                .child(
                    div()
                        .w(px(160.0))
                        .h(px(8.0))
                        .rounded(px(4.0))
                        .bg(palette.bg_pill),
                )
                .child(
                    div()
                        .w(px(112.0))
                        .h(px(8.0))
                        .rounded(px(4.0))
                        .bg(palette.bg_pill),
                ),
        )
}

fn empty_state(
    title: &'static str,
    description: &'static str,
    min_h: f32,
    palette: DesktopPalette,
) -> ui::Div {
    div()
        .w_full()
        .h(px(min_h))
        .px(px(32.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .child(
            state_icon_circle(
                ui_tokens::icons::NOTIFICATION.svg.as_bytes(),
                palette.text_primary,
                palette,
            )
            .mb(px(6.0)),
        )
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .child(title),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .text_align(ui::TextAlign::Center)
                .child(description),
        )
}

fn retry_notifications(shell: &mut DesktopShellView, cx: &mut Context<DesktopShellView>) {
    if shell.cloud.notifications.busy || !shell.cloud.notifications.visible {
        return;
    }
    shell.run_inbox_action(InboxAction::List, cx);
}

fn error_empty_state(
    error: &str,
    retry_label: &'static str,
    min_h: f32,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> ui::Div {
    div()
        .w_full()
        .h(px(min_h))
        .px(px(28.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .child(state_icon_circle(
            ui_tokens::icons::WARNING.svg.as_bytes(),
            palette.danger,
            palette,
        ))
        .child(
            div()
                .text_size(px(13.0))
                .text_color(palette.danger)
                .text_align(ui::TextAlign::Center)
                .child(error.to_owned()),
        )
        .child(
            action_pill("notifications-more", retry_label, palette, true)
                .snapshot(
                    ui::snap_id!("desktop.notifications.retry"),
                    Some(SNAPSHOT_ROOT),
                )
                .on_click(cx.listener(|shell, _, _, cx| retry_notifications(shell, cx))),
        )
}

fn inline_error(
    error: &str,
    t: &'static CommentsNotificationsStrings,
    palette: DesktopPalette,
    enabled: bool,
    cx: &mut Context<DesktopShellView>,
) -> ui::Div {
    div()
        .w_full()
        .mt(px(4.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(4.0))
        .bg(palette.bg_surface)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .text_color(palette.danger)
                .child(error.to_owned()),
        )
        .child(
            action_pill("notifications-more", t.retry, palette, enabled)
                .snapshot(
                    ui::snap_id!("desktop.notifications.retry"),
                    Some(SNAPSHOT_ROOT),
                )
                .on_click(cx.listener(move |shell, _, _, cx| {
                    cx.stop_propagation();
                    if enabled {
                        retry_notifications(shell, cx);
                    }
                })),
        )
}

fn action_pill(
    id: &'static str,
    label: &'static str,
    palette: DesktopPalette,
    enabled: bool,
) -> ui::Stateful<ui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink(0.0)
        .h(px(28.0))
        .px(px(12.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_surface)
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if enabled {
            palette.text_primary
        } else {
            palette.text_muted
        })
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(move |s| s.bg(palette.hover_color))
        })
        .when(!enabled, |el| el.opacity(0.55))
        .child(label)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use ui::{Bounds, ElementId, point, px, size};

    use super::{POPOVER_EMPTY_HEIGHT, POPOVER_WIDTH, popover_rect, unread_badge_label};

    #[test]
    fn notification_interactive_element_ids_are_static_or_tuple_and_unique() {
        let mut ids: Vec<ElementId> = vec![
            ElementId::from("notifications-trigger"),
            ElementId::from("notifications-more"),
            ElementId::from("notifications-dismiss"),
            ElementId::from("notifications"),
            ElementId::from("notifications-more-actions"),
            ElementId::from("notifications-read-all"),
            ElementId::from("notifications-sign-in"),
            ElementId::from("notifications-scroll"),
        ];
        for entry_id in ["n1", "n2", "mention", "comment"] {
            let key = ui::hash(&entry_id);
            ids.push(ElementId::from(("notifications-entry", key)));
            ids.push(ElementId::from(("notifications-read", key)));
        }
        let unique: HashSet<_> = ids.iter().cloned().collect();
        assert_eq!(unique.len(), ids.len());
        for id in &ids {
            if let ElementId::Name(name) = id {
                assert!(!name.is_empty(), "element id must not be empty");
            }
        }
    }

    #[test]
    fn popover_rect_anchors_right_of_sidebar_and_clamps_to_viewport() {
        let trigger = Bounds::new(point(px(8.0), px(190.0)), size(px(232.0), px(30.0)));
        let cases = [
            // Docked desktop (1280x800), empty state: sits 8px right of sidebar, flush with trigger.
            (
                "docked-empty",
                (1280.0, 800.0),
                248.0,
                76.0,
                Some(trigger),
                0,
                false,
                (256.0, 190.0, POPOVER_WIDTH, POPOVER_EMPTY_HEIGHT),
            ),
            // Docked desktop, fallback without measured trigger bounds: aligns below topbar header.
            (
                "docked-fallback",
                (1280.0, 800.0),
                248.0,
                76.0,
                None,
                2,
                false,
                (256.0, 190.0, POPOVER_WIDTH, 264.0),
            ),
            // Short viewport clamps popover upward so it never clips below the window bottom.
            (
                "short-viewport",
                (1280.0, 420.0),
                248.0,
                76.0,
                Some(trigger),
                8,
                true,
                (256.0, 48.0, POPOVER_WIDTH, 360.0),
            ),
            // Narrow viewport clamps horizontally inside [8, vp_w - width - 8].
            (
                "narrow-viewport",
                (400.0, 720.0),
                0.0,
                36.0,
                None,
                0,
                false,
                (12.0, 150.0, POPOVER_WIDTH, POPOVER_EMPTY_HEIGHT),
            ),
        ];

        for (label, viewport, sidebar_w, top_hint, bounds, entries, footer, want) in cases {
            let got = popover_rect(viewport, sidebar_w, top_hint, bounds, entries, footer);
            assert_eq!((got.left, got.top, got.width, got.height), want, "{label}");
            assert!(
                got.left >= 8.0 && got.left + got.width <= viewport.0 - 8.0 + 0.5,
                "{label}: horizontal bounds {got:?} exceed {viewport:?}"
            );
            assert!(
                got.top >= 8.0 && got.top + got.height <= viewport.1 - 12.0 + 0.5,
                "{label}: vertical bounds {got:?} exceed {viewport:?}"
            );
        }
    }

    #[test]
    fn unread_badge_caps_over_99_and_formats_more_indicator() {
        for ((unread, more), want) in [
            ((0, true), "•"),
            ((1, false), "1"),
            ((5, true), "5+"),
            ((99, false), "99"),
            ((100, false), "99+"),
            ((120, true), "99+"),
        ] {
            assert_eq!(unread_badge_label(unread, more), want);
        }
    }

    #[test]
    fn inbox_menu_closes_on_escape_outside_click_and_resets_when_reopened() {
        use affine_client::{
            AccountAccess,
            remote::{
                AccountProfile, Notification, NotificationDocMode, NotificationKind,
                NotificationLevel, NotificationTarget, NotificationsPort, Page, PageQuery,
                RemoteFuture,
            },
        };
        use affine_store::AccountScope;
        use ui::{
            AnyWindowHandle, AppContext, Application, Bounds, HeadlessPlatform, Keystroke,
            WindowBounds, WindowOptions, point, px, size,
        };
        use ui_tokens::ThemeMode;

        struct StubNotifications(Vec<Notification>);

        impl NotificationsPort for StubNotifications {
            fn list_notifications<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a PageQuery,
            ) -> RemoteFuture<'a, Page<Notification>> {
                let items = self.0.clone();
                Box::pin(async move {
                    let total_count = items.len() as u32;
                    Ok(Page {
                        items,
                        start_cursor: None,
                        end_cursor: None,
                        has_next_page: false,
                        total_count,
                    })
                })
            }

            fn read_notification<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
            ) -> RemoteFuture<'a, bool> {
                Box::pin(async { Ok(true) })
            }

            fn read_all_notifications<'a>(
                &'a mut self,
                _: &'a AccountScope,
            ) -> RemoteFuture<'a, bool> {
                Box::pin(async { Ok(true) })
            }
        }

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let state = crate::DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        let handle = app
            .update(|cx| {
                crate::register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| crate::DesktopShellView::new(state, cx)),
                )
            })
            .expect("desktop window");
        let window = platform.windows().into_iter().next().expect("window");

        let scope = AccountScope {
            origin: "https://app.affine.pro".parse().expect("origin"),
            user_id: "lin".to_owned(),
        };
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.cloud.active_scope = Some(scope.clone());
                    view.cloud
                        .access
                        .insert(scope.clone(), AccountAccess::Active);
                    view.cloud
                        .accounts
                        .entry(scope.clone())
                        .or_default()
                        .profile = Some(AccountProfile {
                        id: "lin".to_owned(),
                        email: Some("lin@example.com".to_owned()),
                        name: Some("Lin Chen".to_owned()),
                        avatar_url: None,
                    });
                    view.attach_collab_ports(
                        crate::cloud::DesktopCollabPorts {
                            notifications: Some(Box::new(StubNotifications(vec![Notification {
                                id: "n-menu".into(),
                                kind: NotificationKind::Mention,
                                level: NotificationLevel::Default,
                                read: false,
                                created_at_ms: 1_765_000_000_000,
                                updated_at_ms: 1_765_000_000_000,
                                target: NotificationTarget {
                                    workspace_id: Some("ws-1".into()),
                                    workspace_name: Some("Product Design".into()),
                                    doc_id: Some("doc-arch".into()),
                                    doc_title: Some("Release Spec".into()),
                                    doc_mode: Some(NotificationDocMode::Page),
                                    ..Default::default()
                                },
                            }]))),
                            ..Default::default()
                        },
                        cx,
                    );
                    cx.notify();
                })
                .expect("view")
        });
        window.request_frame();
        platform.run_until_parked();
        window.request_frame();

        let click_id = |id: &str| {
            let center = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let b = window.frame_snapshot().elements[id].bounds;
                        point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
                    })
                    .expect("view")
            });
            window.simulate_click(center);
            platform.run_until_parked();
            window.request_frame();
        };
        let has_id = |id: &str| {
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.frame_snapshot().elements.contains_key(id)
                    })
                    .expect("view")
            })
        };
        let press_escape = || {
            app.update(|cx| {
                AnyWindowHandle::from(handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse("escape").expect("esc"), cx);
                    })
                    .expect("window");
            });
            platform.run_until_parked();
            window.request_frame();
        };

        // 1. Escape closes InboxMenu first while keeping Notifications popover open; second Escape closes popover.
        click_id("desktop.notifications.trigger");
        assert!(has_id("desktop.notifications"));
        click_id("desktop.notifications.actions");
        assert!(has_id("desktop.notifications.read_all"));
        press_escape();
        assert!(
            !has_id("desktop.notifications.read_all"),
            "first Escape must close InboxMenu"
        );
        assert!(
            has_id("desktop.notifications"),
            "Notifications popover must stay open after first Escape"
        );
        press_escape();
        assert!(
            !has_id("desktop.notifications"),
            "second Escape must close Notifications popover"
        );

        // 2. Clicking outside InboxMenu (inside popover header) closes the menu without closing the popover.
        click_id("desktop.notifications.trigger");
        click_id("desktop.notifications.actions");
        assert!(has_id("desktop.notifications.read_all"));
        let popover_header_point = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let b = window.frame_snapshot().elements["desktop.notifications"].bounds;
                    point(px(b.x + 24.0), px(b.y + 24.0))
                })
                .expect("view")
        });
        window.simulate_click(popover_header_point);
        platform.run_until_parked();
        window.request_frame();
        assert!(!has_id("desktop.notifications.read_all"));
        assert!(has_id("desktop.notifications"));

        // 3. Clicking the backdrop while InboxMenu is open closes both and leaves zero residual state on reopen.
        click_id("desktop.notifications.actions");
        assert!(has_id("desktop.notifications.read_all"));
        window.simulate_click(point(px(1200.0), px(700.0)));
        platform.run_until_parked();
        window.request_frame();
        assert!(!has_id("desktop.notifications"));
        assert!(!has_id("desktop.notifications.read_all"));

        click_id("desktop.notifications.trigger");
        assert!(has_id("desktop.notifications"));
        assert!(
            !has_id("desktop.notifications.read_all"),
            "reopening Notifications must reset InboxMenu to closed"
        );

        // 4. Closing via toggle_notifications while InboxMenu is open also resets on reopen.
        click_id("desktop.notifications.actions");
        assert!(has_id("desktop.notifications.read_all"));
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| view.toggle_notifications(cx))
                .expect("view")
        });
        platform.run_until_parked();
        window.request_frame();
        assert!(!has_id("desktop.notifications"));

        click_id("desktop.notifications.trigger");
        assert!(has_id("desktop.notifications"));
        assert!(
            !has_id("desktop.notifications.read_all"),
            "reopening after toggle_notifications must reset InboxMenu to closed"
        );
    }
}
